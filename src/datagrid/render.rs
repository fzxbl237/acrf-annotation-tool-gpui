//! GPUI rendering and event handling for the annotation grid.
//!
//! `GridView` owns a replica of the host's rows and a `GridState`. It renders
//! the search bar, header, virtualized body, popups and status bar, and emits
//! [`GridEvent`]s so the workspace can record undo history, rebuild PDF
//! annotations and keep the side inspector in sync.

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;

use gpui_icons::{LucideIcon, lucide};
use gpui_kit::{prelude::*, *};
use gpuicn::{
    badge::{Badge, BadgeVariant},
    button::{Button, ButtonSize, ButtonVariant},
    empty::{Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyMediaVariant, EmptyTitle},
    input::{Input, InputEvent, InputState},
    separator::Separator,
    theme::{ThemeMode, UiTheme},
    tooltip::{AnchoredTooltip as _, text_tooltip},
};

use crate::model::{Row, SHAPES};

use super::*;

const RESIZE_HANDLE: f64 = 5.;
const FILTER_ZONE: f64 = 24.;
const SCROLLBAR: f64 = 10.;
const REPLACE_BAR_HEIGHT: f64 = 34.;
const SUGGEST_ITEM_HEIGHT: f64 = 30.;
const SUGGEST_VISIBLE: usize = 7;

#[derive(Clone, Debug)]
pub enum GridEvent {
    /// Rows were mutated by an in-grid action. `record` asks the host to
    /// snapshot undo history before replacing its rows.
    RowsChanged { rows: Vec<Row>, record: bool, message: String },
    /// Active/selected row changed. `source` is the source row index.
    SelectionChanged { source: Option<usize> },
    /// Scroll the PDF preview to the given source row.
    Locate { source: usize },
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
    focus: FocusHandle,
    body_bounds: Rc<Cell<Bounds<Pixels>>>,
    header_bounds: Rc<Cell<Bounds<Pixels>>>,
    search_input: Entity<InputState>,
    replace_input: Entity<InputState>,
    replace_open: bool,
    edit_sub: Option<Subscription>,
    filter_sub: Option<Subscription>,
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
                this.state.filter_popup = None;
                this.filter_sub = None;
                this.emit_selection(cx);
                cx.notify();
            }
            InputEvent::PressEnter { shift, .. } => this.step_search(!*shift, window, cx),
            _ => {}
        });
        Self {
            state: GridState::new(),
            rows: Vec::new(),
            chinese: false,
            focus: cx.focus_handle(),
            body_bounds: Rc::new(Cell::new(Bounds::default())),
            header_bounds: Rc::new(Cell::new(Bounds::default())),
            search_input,
            replace_input,
            replace_open: false,
            edit_sub: None,
            filter_sub: None,
            _subs: vec![search_sub],
        }
    }

    // ---- Host integration ------------------------------------------------

    /// Replace rows while preserving selection by source index.
    pub fn set_rows(&mut self, rows: Vec<Row>, cx: &mut Context<Self>) {
        self.rows = rows;
        self.state.editing = None;
        self.edit_sub = None;
        self.state.clear_suggestions();
        self.state.refresh(&self.rows);
        cx.notify();
    }

    /// Replace rows and reset selection, filters, search and scroll.
    pub fn reset(&mut self, rows: Vec<Row>, window: &mut Window, cx: &mut Context<Self>) {
        self.state.editing = None;
        self.edit_sub = None;
        self.state.clear_suggestions();
        self.state.filter_popup = None;
        self.filter_sub = None;
        self.state.combo_popup = None;
        self.state.context_menu = None;
        self.state.header_menu = None;
        self.state.column_chooser = false;
        self.state.adjust = None;
        self.state.drag = None;
        self.state.scrub = None;
        self.state.resize = None;
        self.state.scrollbar_drag = None;
        self.replace_open = false;
        self.search_input.update(cx, |s, cx| s.set_value("", window, cx));
        self.replace_input.update(cx, |s, cx| s.set_value("", window, cx));
        self.rows = rows;
        self.state.clear_all_filters(&self.rows);
        cx.notify();
    }

    pub fn select_source(&mut self, source: Option<usize>, cx: &mut Context<Self>) {
        match source {
            Some(source) => self.state.select_source_row(source),
            None => self.state.clear_selection(),
        }
        cx.notify();
    }

    fn emit_selection(&self, cx: &mut Context<Self>) {
        let source = self.state.current.and_then(|(r, _)| self.state.source_row(r));
        cx.emit(GridEvent::SelectionChanged { source });
    }

    /// Apply an edited copy of the rows, refresh the view and notify the host.
    fn commit_rows(&mut self, rows: Vec<Row>, record: bool, message: impl Into<String>, cx: &mut Context<Self>) {
        let out = rows.clone();
        self.rows = rows;
        self.state.refresh(&self.rows);
        cx.emit(GridEvent::RowsChanged { rows: out, record, message: message.into() });
        cx.notify();
    }

    fn focus_grid(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
    }

    // ---- Coordinate helpers ---------------------------------------------

    fn local_body(&self, position: Point<Pixels>) -> (f64, f64) {
        let b = self.body_bounds.get();
        (
            f64::from(f32::from(position.x - b.origin.x)),
            f64::from(f32::from(position.y - b.origin.y)),
        )
    }

    fn local_header(&self, position: Point<Pixels>) -> (f64, f64) {
        let b = self.header_bounds.get();
        (
            f64::from(f32::from(position.x - b.origin.x)),
            f64::from(f32::from(position.y - b.origin.y)),
        )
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

    fn popup_open(&self) -> bool {
        self.state.filter_popup.is_some()
            || self.state.combo_popup.is_some()
            || self.state.context_menu.is_some()
            || self.state.header_menu.is_some()
            || self.state.column_chooser
            || self.state.adjust.is_some()
    }

    fn close_popups(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let had = self.state.filter_popup.is_some()
            || self.state.combo_popup.is_some()
            || self.state.context_menu.is_some()
            || self.state.header_menu.is_some()
            || self.state.column_chooser
            || self.state.adjust.is_some();
        self.state.filter_popup = None;
        self.filter_sub = None;
        self.state.combo_popup = None;
        self.state.context_menu = None;
        self.state.header_menu = None;
        self.state.column_chooser = false;
        self.state.adjust = None;
        if had {
            self.focus_grid(window, cx);
            cx.notify();
        }
    }

    // ---- Header ----------------------------------------------------------

    fn header_mouse_down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.editing.is_some() {
            self.commit_edit(window, cx);
        }
        self.focus_grid(window, cx);
        let (x, _) = self.local_header(e.position);
        let Some(col) = self.state.layout.column_at(x, self.state.scroll_x, false) else {
            return;
        };
        let (cx0, cw) = self.state.layout.column_rect(col, self.state.scroll_x);
        if cw <= 0. {
            return;
        }
        if x >= cx0 + cw - RESIZE_HANDLE {
            self.state.resize = Some(ResizeState { col, start_x: x, start_width: cw });
            return;
        }
        let column = &self.state.columns[col];
        let filterable = column.filterable && !column.key.is_bool();
        let key = column.key;
        if filterable && x >= cx0 + cw - FILTER_ZONE && x < cx0 + cw - RESIZE_HANDLE {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("输入筛选内容..."));
            let sub = cx.subscribe_in(&input, window, |this, entity, event, _window, cx| match event {
                InputEvent::Change => {
                    if let Some(popup) = &mut this.state.filter_popup {
                        popup.search = entity.read(cx).value().to_string();
                    }
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.apply_filter(cx),
                _ => {}
            });
            let popup_w = 280.;
            let px = cx0.min((self.state.viewport_w - popup_w).max(0.)).max(0.);
            self.state.open_filter_popup(&self.rows, col, px, 0., input.clone());
            if self.state.filter_popup.is_some() {
                self.filter_sub = Some(sub);
                input.update(cx, |s, cx| s.focus(window, cx));
            }
            cx.notify();
            return;
        }
        let _ = key;
    }

    fn header_mouse_right(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.editing.is_some() {
            self.commit_edit(window, cx);
        }
        self.focus_grid(window, cx);
        let (x, _) = self.local_header(e.position);
        self.state.context_menu = None;
        self.state.column_chooser = false;
        self.state.header_menu = Some((x, 0.));
        cx.notify();
    }

    fn header_hover(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let (x, _) = self.local_header(position);
        let mut hover_filter = None;
        let mut hover_resize = None;
        if let Some(col) = self.state.layout.column_at(x, self.state.scroll_x, false) {
            let (cx0, cw) = self.state.layout.column_rect(col, self.state.scroll_x);
            if cw > 0. {
                if x >= cx0 + cw - RESIZE_HANDLE {
                    hover_resize = Some(self.state.columns[col].key);
                } else {
                    let column = &self.state.columns[col];
                    if column.filterable && !column.key.is_bool() && x >= cx0 + cw - FILTER_ZONE {
                        hover_filter = Some(column.key);
                    }
                }
            }
        }
        if self.state.hover_filter != hover_filter || self.state.hover_resize != hover_resize {
            self.state.hover_filter = hover_filter;
            self.state.hover_resize = hover_resize;
            cx.notify();
        }
    }

    // ---- Body pointer handling ------------------------------------------

    fn body_mouse_down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_grid(window, cx);
        if self.state.context_menu.is_some()
            || self.state.combo_popup.is_some()
            || self.state.filter_popup.is_some()
            || self.state.header_menu.is_some()
            || self.state.column_chooser
        {
            self.close_popups(window, cx);
            return;
        }
        let (x, y) = self.local_body(e.position);
        // Clicking inside the inline editor must not commit it; let the input handle the click.
        if let Some(session) = &self.state.editing {
            if let Some((ex, ey, ew, eh)) = self.state.cell_rect(session.row, session.col) {
                if x >= ex && x <= ex + ew && y >= ey && y <= ey + eh {
                    let input = session.input.clone();
                    input.update(cx, |s, cx| s.focus(window, cx));
                    return;
                }
            }
        }
        if self.state.editing.is_some() {
            self.commit_edit(window, cx);
        }
        if self.scrollbar_press(x, y, cx) {
            return;
        }
        let Some((row, col)) = self.state.hit_cell(x, y, false) else {
            self.state.clear_selection();
            self.emit_selection(cx);
            cx.notify();
            return;
        };
        let key = self.state.columns[col].key;
        let mods = &e.modifiers;
        let additive = mods.control || mods.platform;

        if key.is_bool() {
            self.state.select_cell(row, col, additive);
            self.toggle_bool(row, col, cx);
            self.emit_selection(cx);
            return;
        }

        let anchor = self.state.anchor.unwrap_or((row, col));
        if mods.shift {
            self.state.select_range(anchor, (row, col), false, None);
            self.state.current = Some((row, col));
        } else if additive {
            self.state.toggle_cell(row, col);
            self.state.anchor = Some((row, col));
            self.state.current = Some((row, col));
        } else {
            self.state.select_cell(row, col, false);
        }

        if e.click_count >= 2 {
            self.emit_selection(cx);
            self.begin_edit(row, col, None, window, cx);
            return;
        }

        let numeric = key.is_number() && !self.state.columns[col].read_only;
        if numeric {
            if let Some(source) = self.state.source_row(row) {
                if let Some(r) = self.rows.get(source) {
                    if let CellVal::Int(v) = key.value(r) {
                        self.state.scrub = Some(ScrubState {
                            row,
                            col,
                            start_x: x,
                            start_value: v,
                            before: CellVal::Int(v),
                            moved: false,
                        });
                    }
                }
            }
        } else {
            self.state.drag = Some(DragSelect {
                append: additive,
                base: self.state.selected.clone(),
                anchor: if mods.shift { anchor } else { (row, col) },
                start: (x, y),
                did_drag: false,
                pending_edit: None,
            });
        }
        self.emit_selection(cx);
        cx.notify();
    }

    fn body_right_down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_grid(window, cx);
        if self.state.editing.is_some() {
            self.commit_edit(window, cx);
        }
        let (x, y) = self.local_body(e.position);
        if let Some((row, col)) = self.state.hit_cell(x, y, false) {
            if !self.state.is_selected(row, col) {
                self.state.select_cell(row, col, false);
                self.emit_selection(cx);
            }
            if let Some(source) = self.state.source_row(row) {
                self.state.header_menu = None;
                self.state.column_chooser = false;
                self.state.context_menu = Some(ContextMenu { x, y, view_row: row, source, col });
            }
        }
        cx.notify();
    }

    fn root_mouse_move(&mut self, e: &MouseMoveEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let (x, y) = self.local_body(e.position);
        let header_bounds = self.header_bounds.get();
        let in_header = e.position.y >= header_bounds.origin.y
            && e.position.y < header_bounds.origin.y + header_bounds.size.height
            && e.position.x >= header_bounds.origin.x
            && e.position.x < header_bounds.origin.x + header_bounds.size.width;

        if self.state.resize.is_some() {
            if e.pressed_button != Some(MouseButton::Left) {
                self.state.resize = None;
                cx.notify();
                return;
            }
            if let Some(resize) = &self.state.resize {
                let (col, start_x, start_width) = (resize.col, resize.start_x, resize.start_width);
                let min = self.state.columns[col].min_width.max(24.);
                let width = (start_width + (x - start_x)).max(min);
                self.state.columns[col].width = WidthSpec::Pixels(width);
                self.state.relayout();
                cx.notify();
            }
            return;
        }
        if self.state.scrub.is_some() {
            if e.pressed_button != Some(MouseButton::Left) {
                self.state.scrub = None;
                cx.notify();
                return;
            }
            self.drag_scrub(x, cx);
            return;
        }
        if let Some(drag) = self.state.drag.as_ref() {
            if e.pressed_button != Some(MouseButton::Left) {
                self.state.drag = None;
                return;
            }
            let (anchor, append, start, mut did) = (drag.anchor, drag.append, drag.start, drag.did_drag);
            if (x - start.0).hypot(y - start.1) > 3. {
                did = true;
            }
            if did {
                if let Some(cell) = self.state.hit_cell(x, y, true) {
                    let base = self.state.drag.as_ref().map(|d| d.base.clone());
                    self.state.select_range(anchor, cell, append, base.as_ref());
                    self.state.current = Some(cell);
                    cx.notify();
                }
            }
            if let Some(drag) = self.state.drag.as_mut() {
                drag.did_drag = did;
            }
            return;
        }
        if let Some(scroll) = self.state.scrollbar_drag {
            if e.pressed_button != Some(MouseButton::Left) {
                self.state.scrollbar_drag = None;
                cx.notify();
                return;
            }
            match scroll {
                ScrollbarDrag::Vertical { start_y, start_offset } => {
                    let track = (self.state.viewport_h - SCROLLBAR).max(1.);
                    let thumb = self.scrollbar_thumb_v();
                    let travel = (track - thumb).max(1.);
                    let max = self.state.max_scroll_y();
                    self.state.scroll_y = (start_offset + (y - start_y) / travel * max).clamp(0., max);
                }
                ScrollbarDrag::Horizontal { start_x, start_offset } => {
                    let track = (self.state.viewport_w - SCROLLBAR).max(1.);
                    let thumb = self.scrollbar_thumb_h();
                    let travel = (track - thumb).max(1.);
                    let max = self.state.layout.max_scroll_x();
                    self.state.scroll_x = (start_offset + (x - start_x) / travel * max).clamp(0., max);
                }
            }
            cx.notify();
            return;
        }
        if in_header {
            if self.state.hover.is_some() {
                self.state.hover = None;
                cx.notify();
            }
            self.header_hover(e.position, cx);
            return;
        }
        if self.state.hover_filter.is_some() || self.state.hover_resize.is_some() {
            self.state.hover_filter = None;
            self.state.hover_resize = None;
            cx.notify();
        }
        let cell = self.state.hit_cell(x, y, false);
        let row_changed = self.state.hover.map(|(r, _)| r) != cell.map(|(r, _)| r);
        self.state.hover = cell;
        if row_changed {
            cx.notify();
        }
    }

    fn finish_pointer(&mut self, cx: &mut Context<Self>) {
        let moved = self.state.scrub.as_ref().is_some_and(|s| s.moved);
        let had = self.state.drag.is_some()
            || self.state.scrub.is_some()
            || self.state.resize.is_some()
            || self.state.scrollbar_drag.is_some();
        self.state.drag = None;
        self.state.scrub = None;
        self.state.resize = None;
        self.state.scrollbar_drag = None;
        if moved {
            cx.emit(GridEvent::Message { text: "已调整数值".into(), error: false });
        }
        if had {
            self.emit_selection(cx);
            cx.notify();
        }
    }

    fn body_scroll(&mut self, e: &ScrollEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let (dx, dy) = match e.delta {
            ScrollDelta::Pixels(p) => (f64::from(f32::from(p.x)), f64::from(f32::from(p.y))),
            ScrollDelta::Lines(p) => (f64::from(p.x) * 24., f64::from(p.y) * ROW_HEIGHT),
        };
        if dx == 0. && dy == 0. {
            return;
        }
        self.state.scroll_by(-dx, -dy);
        cx.notify();
    }

    fn scrollbar_thumb_v(&self) -> f64 {
        let track = (self.state.viewport_h - SCROLLBAR).max(1.);
        let content = self.state.view.len() as f64 * ROW_HEIGHT;
        if content <= 0. {
            return track;
        }
        (track * self.state.viewport_h / content).clamp(24f64.min(track), track)
    }

    fn scrollbar_thumb_h(&self) -> f64 {
        let track = (self.state.viewport_w - SCROLLBAR).max(1.);
        let content = self.state.layout.scroll_width;
        if content <= 0. {
            return track;
        }
        (track * self.state.layout.scroll_viewport() / content).clamp(24f64.min(track), track)
    }

    fn scrollbar_press(&mut self, x: f64, y: f64, cx: &mut Context<Self>) -> bool {
        let v_track = (self.state.viewport_h - SCROLLBAR).max(1.);
        let v_max = self.state.max_scroll_y();
        if v_max > 0. && x >= self.state.viewport_w - SCROLLBAR && y <= v_track {
            let thumb = self.scrollbar_thumb_v();
            let travel = (v_track - thumb).max(1.);
            let top = self.state.scroll_y / v_max * travel;
            if y >= top && y <= top + thumb {
                self.state.scrollbar_drag = Some(ScrollbarDrag::Vertical { start_y: y, start_offset: self.state.scroll_y });
            } else {
                let target = ((y - thumb / 2.) / travel * v_max).clamp(0., v_max);
                self.state.scroll_y = target;
                self.state.scrollbar_drag = Some(ScrollbarDrag::Vertical { start_y: y, start_offset: target });
            }
            cx.notify();
            return true;
        }
        let h_track = (self.state.viewport_w - SCROLLBAR).max(1.);
        let h_max = self.state.layout.max_scroll_x();
        if h_max > 0. && y >= self.state.viewport_h - SCROLLBAR && x <= h_track {
            let thumb = self.scrollbar_thumb_h();
            let travel = (h_track - thumb).max(1.);
            let left = self.state.scroll_x / h_max * travel;
            if x >= left && x <= left + thumb {
                self.state.scrollbar_drag = Some(ScrollbarDrag::Horizontal { start_x: x, start_offset: self.state.scroll_x });
            } else {
                let target = ((x - thumb / 2.) / travel * h_max).clamp(0., h_max);
                self.state.scroll_x = target;
                self.state.scrollbar_drag = Some(ScrollbarDrag::Horizontal { start_x: x, start_offset: target });
            }
            cx.notify();
            return true;
        }
        false
    }

    // ---- Cell actions ----------------------------------------------------

    fn toggle_bool(&mut self, row: usize, col: usize, cx: &mut Context<Self>) {
        let Some(source) = self.state.source_row(row) else { return; };
        let key = self.state.columns[col].key;
        let Some(r) = self.rows.get(source) else { return; };
        let CellVal::Bool(v) = key.value(r) else { return; };
        let mut rows = self.rows.clone();
        if let Some(target) = rows.get_mut(source) {
            if key.set_value(target, &CellVal::Bool(!v)).is_ok() {
                self.commit_rows(rows, true, format!("已修改{}", key.header()), cx);
            }
        }
    }

    fn drag_scrub(&mut self, x: f64, cx: &mut Context<Self>) {
        let Some(scrub) = self.state.scrub.as_ref() else { return; };
        let (row, col, start_x, start_value) = (scrub.row, scrub.col, scrub.start_x, scrub.start_value);
        let delta = ((x - start_x) / 6.0).round() as i32;
        let Some(source) = self.state.source_row(row) else { return; };
        let key = self.state.columns[col].key;
        let ColKind::Number { step, min } = key.kind() else { return; };
        let mut value = start_value.saturating_add(delta.saturating_mul(step));
        if let Some(min) = min {
            value = value.max(min);
        }
        let Some(current) = self.rows.get(source).and_then(|r| match key.value(r) {
            CellVal::Int(v) => Some(v),
            _ => None,
        }) else {
            return;
        };
        if value == current {
            return;
        }
        let record = !self.state.scrub.as_ref().is_some_and(|s| s.moved);
        let mut rows = self.rows.clone();
        if let Some(target) = rows.get_mut(source) {
            if key.set_value(target, &CellVal::Int(value)).is_ok() {
                if let Some(scrub) = self.state.scrub.as_mut() {
                    scrub.moved = true;
                }
                self.commit_rows(rows, record, String::new(), cx);
            }
        }
    }

    // ---- Editing ---------------------------------------------------------

    fn subscribe_edit(input: &Entity<InputState>, window: &mut Window, cx: &mut Context<Self>) -> Subscription {
        cx.subscribe_in(input, window, move |this, entity, event, window, cx| match event {
            InputEvent::PressEnter { .. } => this.commit_edit(window, cx),
            InputEvent::Blur => {
                if this.state.editing.as_ref().is_some_and(|e| &e.input == entity) {
                    this.commit_edit(window, cx);
                }
            }
            InputEvent::Change => {
                this.request_suggestions(&entity, cx);
                cx.notify();
            }
            InputEvent::Focus => cx.notify(),
        })
    }

    fn begin_edit(&mut self, row: usize, col: usize, initial: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(source) = self.state.source_row(row) else { return; };
        let Some(column) = self.state.columns.get(col) else { return; };
        let key = column.key;
        if key.is_bool() {
            self.toggle_bool(row, col, cx);
            return;
        }
        if matches!(column.kind, ColKind::Combo(_)) {
            self.open_combo(row, col, cx);
            return;
        }
        if !column.editable() {
            return;
        }
        let Some(row_data) = self.rows.get(source) else { return; };
        let original = key.edit_text(row_data);
        let text = initial.unwrap_or_else(|| original.clone());
        let input = cx.new(|cx| InputState::new(window, cx).default_value(text));
        self.edit_sub = Some(Self::subscribe_edit(&input, window, cx));
        input.update(cx, |s, cx| {
            let end = s.text().len();
            s.set_selected_range(end..end, cx);
            s.focus(window, cx);
        });
        self.state.editing = Some(EditSession { row, col, original, input: input.clone() });
        if key == ColKey::Annotation {
            self.request_suggestions(&input, cx);
        }
        cx.notify();
    }

    fn request_suggestions(&mut self, entity: &Entity<InputState>, cx: &mut Context<Self>) {
        let Some(session) = &self.state.editing else { return; };
        if session.input != *entity {
            return;
        }
        if self.state.columns[session.col].key != ColKey::Annotation {
            return;
        }
        let context = entity.read(cx).value().to_string();
        self.state.clear_suggestions();
        let seq = self.state.suggest_seq;
        cx.emit(GridEvent::Suggest { seq, context });
    }

    /// Receive AutoComplete results from the host. Stale responses are dropped.
    pub fn set_suggestions(&mut self, seq: u64, items: Vec<SuggestionItem>, cx: &mut Context<Self>) {
        if seq != self.state.suggest_seq {
            return;
        }
        let Some(session) = &self.state.editing else { return; };
        if self.state.columns[session.col].key != ColKey::Annotation {
            return;
        }
        self.state.suggestions = items;
        self.state.suggest_index = None;
        self.state.suggest_scroll = 0;
        cx.notify();
    }

    fn accept_suggestion(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.state.suggestions.get(index).cloned() else { return; };
        let Some(session) = &self.state.editing else { return; };
        let input = session.input.clone();
        input.update(cx, |s, cx| s.set_value(item.content, window, cx));
        self.state.clear_suggestions();
        self.commit_edit(window, cx);
    }

    fn capture_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.editing.is_none() || self.state.suggestions.is_empty() {
            return;
        }
        let key = e.keystroke.key.as_str();
        match key {
            "down" | "up" => {
                let len = self.state.suggestions.len();
                if len == 0 {
                    return;
                }
                let next = if key == "down" {
                    match self.state.suggest_index {
                        None => 0,
                        Some(i) => (i + 1).min(len - 1),
                    }
                } else {
                    match self.state.suggest_index {
                        None => len - 1,
                        Some(i) => i.saturating_sub(1),
                    }
                };
                self.state.suggest_index = Some(next);
                let visible = SUGGEST_VISIBLE;
                if next < self.state.suggest_scroll {
                    self.state.suggest_scroll = next;
                } else if next >= self.state.suggest_scroll + visible {
                    self.state.suggest_scroll = next + 1 - visible;
                }
                cx.notify();
                cx.stop_propagation();
            }
            "enter" | "tab" => {
                if let Some(index) = self.state.suggest_index {
                    self.accept_suggestion(index, window, cx);
                    cx.stop_propagation();
                }
            }
            "escape" => {
                self.state.clear_suggestions();
                cx.notify();
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    /// Commits any in-progress cell edit and returns the latest rows if an edit was active.
    pub fn flush_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Vec<Row>> {
        if self.state.editing.is_none() {
            return None;
        }
        self.commit_edit(window, cx);
        Some(self.rows.clone())
    }

    fn commit_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.state.editing.take() else { return; };
        self.edit_sub = None;
        self.state.clear_suggestions();
        let text = session.input.read(cx).value().to_string();
        let key = self.state.columns[session.col].key;
        let Some(source) = self.state.source_row(session.row) else {
            self.focus_grid(window, cx);
            return;
        };
        let parsed = match key.kind() {
            ColKind::Number { .. } => key.parse_number(&text),
            _ => Ok(CellVal::Text(text)),
        };
        let result = parsed.and_then(|value| {
            let mut rows = self.rows.clone();
            let row = rows.get_mut(source).ok_or_else(|| "目标行不存在".to_string())?;
            key.set_value(row, &value)?;
            Ok(rows)
        });
        match result {
            Ok(rows) => {
                self.focus_grid(window, cx);
                if rows.get(source) != self.rows.get(source) {
                    self.commit_rows(rows, true, format!("已修改{}", key.header()), cx);
                } else {
                    cx.notify();
                }
            }
            Err(message) => {
                let input = session.input.clone();
                self.edit_sub = Some(Self::subscribe_edit(&input, window, cx));
                input.update(cx, |s, cx| s.focus(window, cx));
                self.state.editing = Some(session);
                cx.emit(GridEvent::Message { text: message, error: true });
                cx.notify();
            }
        }
    }

    fn cancel_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.editing.take().is_none() {
            return;
        }
        self.edit_sub = None;
        self.state.clear_suggestions();
        self.focus_grid(window, cx);
        cx.notify();
    }

    fn open_combo(&mut self, row: usize, col: usize, cx: &mut Context<Self>) {
        let Some(source) = self.state.source_row(row) else { return; };
        let Some(row_data) = self.rows.get(source) else { return; };
        let key = self.state.columns[col].key;
        let Some((x, y, _, _)) = self.state.cell_rect(row, col) else { return; };
        let selected = key.display(row_data);
        self.state.combo_popup = Some(ComboPopup { row, col, x, y: y + ROW_HEIGHT, selected });
        cx.notify();
    }

    fn choose_combo(&mut self, shape: &str, cx: &mut Context<Self>) {
        let Some(popup) = self.state.combo_popup.take() else { return; };
        let Some(source) = self.state.source_row(popup.row) else { return; };
        let key = self.state.columns[popup.col].key;
        let mut rows = self.rows.clone();
        if let Some(row) = rows.get_mut(source) {
            if key.set_value(row, &CellVal::Text(shape.to_string())).is_ok() {
                self.commit_rows(rows, true, format!("已修改{}", key.header()), cx);
                return;
            }
        }
        cx.notify();
    }

    // ---- Filters, search, replace ---------------------------------------

    fn apply_filter(&mut self, cx: &mut Context<Self>) {
        if let Some(popup) = &mut self.state.filter_popup {
            popup.search = popup.search_input.read(cx).value().to_string();
        }
        self.state.apply_filter_popup(&self.rows);
        self.filter_sub = None;
        self.emit_selection(cx);
        cx.notify();
    }

    fn clear_filter_popup(&mut self, cx: &mut Context<Self>) {
        let Some(popup) = self.state.filter_popup.take() else { return; };
        self.filter_sub = None;
        self.state.clear_filter(popup.col, &self.rows);
        self.emit_selection(cx);
        cx.notify();
    }

    fn toggle_filter_value(&mut self, key: &str, cx: &mut Context<Self>) {
        if let Some(popup) = &mut self.state.filter_popup {
            if !popup.checked.remove(key) {
                popup.checked.insert(key.to_string());
            }
        }
        cx.notify();
    }

    fn toggle_filter_all(&mut self, cx: &mut Context<Self>) {
        if let Some(popup) = &mut self.state.filter_popup {
            let visible: Vec<String> = popup.visible_values().into_iter().cloned().collect();
            let all = popup.all_visible_checked() == Some(true);
            for value in visible {
                let key = value.to_lowercase();
                if all {
                    popup.checked.remove(&key);
                } else {
                    popup.checked.insert(key);
                }
            }
        }
        cx.notify();
    }

    fn sort_filter_values(&mut self, ascending: bool, cx: &mut Context<Self>) {
        if let Some(popup) = &mut self.state.filter_popup {
            popup.sort_values(ascending);
        }
        cx.notify();
    }

    fn set_filter_mode(&mut self, mode: FilterMatchMode, cx: &mut Context<Self>) {
        if let Some(popup) = &mut self.state.filter_popup {
            popup.match_mode = mode;
        }
        cx.notify();
    }

    fn clear_all_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.filter_popup = None;
        self.filter_sub = None;
        self.state.clear_all_filters(&self.rows);
        self.search_input.update(cx, |s, cx| s.set_value("", window, cx));
        self.emit_selection(cx);
        cx.notify();
    }

    fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_input.update(cx, |s, cx| s.set_value("", window, cx));
        self.state.set_search(&self.rows, String::new());
        self.emit_selection(cx);
        cx.notify();
    }

    fn step_search(&mut self, forward: bool, _window: &mut Window, cx: &mut Context<Self>) {
        if self.state.move_search_match(forward).is_some() {
            self.emit_selection(cx);
        }
        cx.notify();
    }

    fn toggle_replace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.replace_open = !self.replace_open;
        if self.replace_open {
            self.replace_input.update(cx, |s, cx| s.focus(window, cx));
        }
        cx.notify();
    }

    fn replace_scope_rows(&self) -> Vec<usize> {
        let selected = self.state.selected_source_rows();
        if !selected.is_empty() {
            selected
        } else {
            self.state.view.clone()
        }
    }

    fn replace_in_rows(&mut self, find: &str, replacement: &str, sources: &[usize], first_only: bool, cx: &mut Context<Self>) {
        if find.is_empty() {
            cx.emit(GridEvent::Message { text: "请输入查找内容。".into(), error: true });
            return;
        }
        let keys: Vec<ColKey> = self
            .state
            .columns
            .iter()
            .filter(|c| c.visible && matches!(c.kind, ColKind::Text) && !c.read_only && !matches!(c.key, ColKey::CalloutShape))
            .map(|c| c.key)
            .collect();
        let mut rows = self.rows.clone();
        let mut count = 0usize;
        'outer: for &source in sources {
            let Some(row) = rows.get_mut(source) else { continue; };
            for &key in &keys {
                let value = key.display(row);
                if !value.contains(find) {
                    continue;
                }
                if first_only {
                    let replaced = value.replacen(find, replacement, 1);
                    if key.set_value(row, &CellVal::Text(replaced)).is_ok() {
                        count += 1;
                    }
                    break 'outer;
                }
                let replaced = value.replace(find, replacement);
                let n = value.matches(find).count();
                if key.set_value(row, &CellVal::Text(replaced)).is_ok() {
                    count += n;
                }
            }
        }
        if count > 0 {
            self.commit_rows(rows, true, format!("已替换 {count} 处"), cx);
        } else {
            cx.emit(GridEvent::Message { text: "未找到匹配内容".into(), error: false });
        }
    }

    fn replace_one(&mut self, cx: &mut Context<Self>) {
        let find = self.search_input.read(cx).value().to_string();
        let replacement = self.replace_input.read(cx).value().to_string();
        let sources = self.replace_scope_rows();
        self.replace_in_rows(&find, &replacement, &sources, true, cx);
    }

    fn replace_all(&mut self, cx: &mut Context<Self>) {
        let find = self.search_input.read(cx).value().to_string();
        let replacement = self.replace_input.read(cx).value().to_string();
        let sources = self.replace_scope_rows();
        self.replace_in_rows(&find, &replacement, &sources, false, cx);
    }

    // ---- Selection / clipboard / commands --------------------------------

    fn visible_col_offset(&self, start: usize, offset: usize) -> Option<usize> {
        let mut col = start;
        if self.state.columns.get(col).is_none_or(|c| !c.visible) {
            while col < self.state.columns.len() && !self.state.columns[col].visible {
                col += 1;
            }
        }
        if offset == 0 {
            return (col < self.state.columns.len()).then_some(col);
        }
        let mut remaining = offset;
        while remaining > 0 {
            col += 1;
            while col < self.state.columns.len() && !self.state.columns[col].visible {
                col += 1;
            }
            if col >= self.state.columns.len() {
                return None;
            }
            remaining -= 1;
        }
        Some(col)
    }

    fn select_all(&mut self, cx: &mut Context<Self>) {
        let Some(first_col) = self.state.first_visible_column() else { return; };
        let cols: Vec<usize> = (0..self.state.columns.len()).filter(|&c| self.state.columns[c].visible).collect();
        self.state.selected.clear();
        for row in 0..self.state.view.len() {
            for &col in &cols {
                self.state.selected.insert((row, col));
            }
        }
        self.state.anchor = Some((0, first_col));
        self.state.current = Some((0, first_col));
        self.emit_selection(cx);
        cx.notify();
    }

    fn copy_selection(&mut self, cx: &mut Context<Self>) {
        let Some((r0, r1, c0, c1)) = self.state.selected_bounds() else { return; };
        let mut lines = Vec::new();
        let mut cells = 0usize;
        for r in r0..=r1 {
            let Some(source) = self.state.source_row(r) else { continue; };
            let Some(row) = self.rows.get(source) else { continue; };
            let mut cols = Vec::new();
            for c in c0..=c1 {
                let Some(column) = self.state.columns.get(c) else { continue; };
                if !column.visible {
                    continue;
                }
                cols.push(column.key.display(row).replace(['\t', '\r', '\n'], " "));
                cells += 1;
            }
            lines.push(cols.join("\t"));
        }
        if lines.is_empty() {
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(lines.join("\n")));
        cx.emit(GridEvent::Message { text: format!("已复制 {cells} 个单元格"), error: false });
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else { return; };
        let Some((start_row, start_col)) = self
            .state
            .current
            .or_else(|| self.state.selected_bounds().map(|(r, _, c, _)| (r, c)))
        else {
            return;
        };
        let mut rows = self.rows.clone();
        let mut changed = false;
        for (dr, line) in text.lines().enumerate() {
            let view_row = start_row + dr;
            let Some(source) = self.state.source_row(view_row) else { break; };
            for (dc, cell) in line.split('\t').enumerate() {
                let Some(col) = self.visible_col_offset(start_col, dc) else { break; };
                let column = &self.state.columns[col];
                let key = column.key;
                if !column.editable() || key.is_bool() {
                    continue;
                }
                let value = match key.kind() {
                    ColKind::Number { .. } => match key.parse_number(cell) {
                        Ok(v) => v,
                        Err(_) => continue,
                    },
                    ColKind::Combo(_) => CellVal::Text(cell.to_string()),
                    _ => CellVal::Text(cell.to_string()),
                };
                if let Some(row) = rows.get_mut(source) {
                    if key.set_value(row, &value).is_ok() {
                        changed = true;
                    }
                }
            }
        }
        if changed {
            self.commit_rows(rows, true, "已粘贴", cx);
            self.emit_selection(cx);
        } else {
            cx.emit(GridEvent::Message { text: "没有可粘贴的单元格".into(), error: false });
        }
    }

    fn clear_selected(&mut self, cx: &mut Context<Self>) {
        let cells: Vec<(usize, usize)> = self.state.selected.iter().copied().collect();
        if cells.is_empty() {
            return;
        }
        let mut rows = self.rows.clone();
        let mut changed = false;
        for (view_row, col) in cells {
            let Some(source) = self.state.source_row(view_row) else { continue; };
            let column = &self.state.columns[col];
            if !matches!(column.kind, ColKind::Text) || column.read_only {
                continue;
            }
            if let Some(row) = rows.get_mut(source) {
                if column.key.set_value(row, &CellVal::Text(String::new())).is_ok() {
                    changed = true;
                }
            }
        }
        if changed {
            self.commit_rows(rows, true, "已清除所选单元格", cx);
        }
    }

    fn copy_row(&mut self, source: usize, cx: &mut Context<Self>) {
        let Some(src) = self.rows.get(source).cloned() else { return; };
        let mut copy = src.clone();
        copy.annotation_unique_id = uuid::Uuid::new_v4().to_string();
        if copy.kind.eq_ignore_ascii_case("Header") {
            copy.kind = "Variable".into();
            copy.form_outline.clear();
        }
        if !copy.annotation_text.trim().is_empty() {
            let width = if src.width > 0 {
                f64::from(src.width)
            } else {
                crate::model::text_width(&src.annotation_text, 12., self.chinese, false)
            };
            copy.x = copy.x.saturating_add(width.round() as i32 + 10);
        }
        copy.width = 0;
        copy.line = 1;
        copy.is_selected = false;
        copy.is_highlighted = false;
        let insert_at = (source + 1).min(self.rows.len());
        let mut rows = self.rows.clone();
        rows.insert(insert_at, copy);
        self.state.context_menu = None;
        self.commit_rows(rows, true, "已复制选中注释", cx);
        self.state.select_source_row(insert_at);
        self.emit_selection(cx);
        cx.notify();
    }

    fn context_targets(&self, source: usize) -> Vec<usize> {
        let selected = self.state.selected_source_rows();
        if selected.contains(&source) {
            selected
        } else {
            vec![source]
        }
    }

    fn context_target_ids(&self, source: usize) -> Vec<String> {
        self.context_targets(source)
            .into_iter()
            .filter_map(|s| self.rows.get(s).map(|r| r.annotation_unique_id.clone()))
            .collect()
    }

    fn uppercase_targets(&mut self, source: usize, cx: &mut Context<Self>) {
        let targets = self.context_targets(source);
        let mut rows = self.rows.clone();
        let mut changed = false;
        for target in targets {
            if let Some(row) = rows.get_mut(target) {
                let upper = row.annotation_text.to_uppercase();
                if upper != row.annotation_text {
                    row.annotation_text = upper;
                    changed = true;
                }
            }
        }
        self.state.context_menu = None;
        if changed {
            self.commit_rows(rows, true, "已转为大写", cx);
        } else {
            cx.notify();
        }
    }

    fn toggle_highlight(&mut self, source: usize, cx: &mut Context<Self>) {
        let highlight = self.rows.get(source).is_some_and(|r| !r.is_highlighted);
        let targets = self.context_targets(source);
        let mut rows = self.rows.clone();
        let mut changed = false;
        for target in targets {
            if let Some(row) = rows.get_mut(target) {
                if row.is_highlighted != highlight {
                    row.is_highlighted = highlight;
                    changed = true;
                }
            }
        }
        self.state.context_menu = None;
        if changed {
            let message = if highlight { "已高亮选中行" } else { "已取消高亮" };
            self.commit_rows(rows, true, message, cx);
            self.emit_selection(cx);
        } else {
            cx.notify();
        }
    }

    fn delete_selected(&mut self, cx: &mut Context<Self>) {
        let sources: HashSet<usize> = self.state.selected_source_rows().into_iter().collect();
        self.state.context_menu = None;
        if sources.is_empty() {
            return;
        }
        let count = sources.len();
        let rows: Vec<Row> = self
            .rows
            .iter()
            .enumerate()
            .filter(|(i, _)| !sources.contains(i))
            .map(|(_, r)| r.clone())
            .collect();
        self.commit_rows(rows, true, format!("已删除 {count} 行"), cx);
        self.emit_selection(cx);
    }

    fn open_adjust(&mut self, op: AdjustOp, targets: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| InputState::new(window, cx).default_value("0"));
        self.state.context_menu = None;
        self.state.header_menu = None;
        self.state.column_chooser = false;
        self.state.adjust = Some(AdjustDialog { op, input: input.clone(), targets, error: String::new() });
        input.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    fn cancel_adjust(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.adjust = None;
        self.focus_grid(window, cx);
        cx.notify();
    }

    fn confirm_adjust(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.state.adjust.take() else { return; };
        let text = dialog.input.read(cx).value().trim().to_string();
        let offset = match text.parse::<i32>() {
            Ok(value) => value,
            Err(_) => {
                let message = if text.parse::<i128>().is_ok() || text.parse::<f64>().is_ok() {
                    "偏移量超出整数范围。"
                } else {
                    "请输入偏移量。"
                };
                self.state.adjust = Some(AdjustDialog { error: message.into(), ..dialog });
                cx.notify();
                return;
            }
        };
        if offset == 0 {
            cx.notify();
            return;
        }
        let mut rows = self.rows.clone();
        let mut overflow = false;
        for id in &dialog.targets {
            let Some(row) = rows.iter_mut().find(|r| &r.annotation_unique_id == id) else { continue; };
            match dialog.op {
                AdjustOp::X => match row.x.checked_add(offset) {
                    Some(value) => row.x = value,
                    None => {
                        overflow = true;
                        break;
                    }
                },
                AdjustOp::Y => match row.y.checked_add(offset) {
                    Some(value) => row.y = value,
                    None => {
                        overflow = true;
                        break;
                    }
                },
            }
        }
        if overflow {
            self.state.adjust = Some(AdjustDialog { error: "坐标更新会超出整数范围，未修改任何观测。".into(), ..dialog });
            cx.notify();
            return;
        }
        let message = format!("已{}", dialog.op.title());
        self.commit_rows(rows, true, message, cx);
    }

    fn toggle_column(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(column) = self.state.columns.get_mut(index) {
            column.visible = !column.visible;
        }
        self.state.relayout();
        self.state.refresh(&self.rows);
        cx.notify();
    }

    // ---- Keyboard --------------------------------------------------------

    fn key_down(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let ks = &e.keystroke;
        let key = ks.key.as_str();
        let mods = &ks.modifiers;

        if key == "escape" {
            if !self.state.suggestions.is_empty() {
                self.state.clear_suggestions();
                cx.notify();
                cx.stop_propagation();
                return;
            }
            if self.state.editing.is_some() {
                self.cancel_edit(window, cx);
                cx.stop_propagation();
                return;
            }
            if self.popup_open() {
                self.close_popups(window, cx);
                cx.stop_propagation();
                return;
            }
        }
        if !self.focus.is_focused(window) {
            return;
        }

        let command = mods.control || mods.platform;
        if command {
            match key {
                "c" => {
                    self.copy_selection(cx);
                    cx.stop_propagation();
                    return;
                }
                "v" => {
                    self.paste(cx);
                    cx.stop_propagation();
                    return;
                }
                "x" => {
                    self.copy_selection(cx);
                    self.delete_selected(cx);
                    cx.stop_propagation();
                    return;
                }
                "z" => {
                    cx.emit(GridEvent::Undo);
                    cx.stop_propagation();
                    return;
                }
                "y" => {
                    cx.emit(GridEvent::Redo);
                    cx.stop_propagation();
                    return;
                }
                "a" => {
                    self.select_all(cx);
                    cx.stop_propagation();
                    return;
                }
                "f" => {
                    self.search_input.update(cx, |s, cx| {
                        s.focus(window, cx);
                        s.select_all(window, cx);
                    });
                    cx.stop_propagation();
                    return;
                }
                "h" => {
                    if !self.replace_open {
                        self.replace_open = true;
                    }
                    self.replace_input.update(cx, |s, cx| s.focus(window, cx));
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                _ => {}
            }
        }

        match key {
            "up" => {
                self.navigate(0, -1, mods.shift, cx);
                cx.stop_propagation();
            }
            "down" => {
                self.navigate(0, 1, mods.shift, cx);
                cx.stop_propagation();
            }
            "left" => {
                self.navigate(-1, 0, mods.shift, cx);
                cx.stop_propagation();
            }
            "right" => {
                self.navigate(1, 0, mods.shift, cx);
                cx.stop_propagation();
            }
            "tab" => {
                self.tab_move(mods.shift, cx);
                cx.stop_propagation();
            }
            "home" => {
                if let Some((row, _)) = self.state.current {
                    if let Some(first) = self.state.first_visible_column() {
                        self.state.select_cell(row, first, false);
                        self.state.ensure_cell_visible(row, first);
                        self.emit_selection(cx);
                        cx.notify();
                    }
                }
                cx.stop_propagation();
            }
            "end" => {
                if let Some((row, _)) = self.state.current {
                    if let Some(last) = self.state.columns.iter().rposition(|c| c.visible) {
                        self.state.select_cell(row, last, false);
                        self.state.ensure_cell_visible(row, last);
                        self.emit_selection(cx);
                        cx.notify();
                    }
                }
                cx.stop_propagation();
            }
            "pageup" | "pagedown" => {
                let page = ((self.state.viewport_h / ROW_HEIGHT).floor() as i32).max(1);
                let delta = if key == "pageup" { -page } else { page };
                self.navigate(0, delta, mods.shift, cx);
                cx.stop_propagation();
            }
            "enter" | "f2" => {
                if let Some((row, col)) = self.state.current {
                    self.begin_edit(row, col, None, window, cx);
                }
                cx.stop_propagation();
            }
            "delete" | "backspace" => {
                self.clear_selected(cx);
                cx.stop_propagation();
            }
            _ => {
                if let Some(ch) = &ks.key_char {
                    if !mods.control && !mods.alt && !mods.platform && !ch.is_empty() && ch.chars().count() == 1 {
                        let ch = ch.clone();
                        let target = self
                            .state
                            .current
                            .or_else(|| self.state.first_visible_column().map(|c| (0, c)));
                        if let Some((row, col)) = target {
                            self.begin_edit(row, col, Some(ch), window, cx);
                            cx.stop_propagation();
                        }
                    }
                }
            }
        }
    }

    fn navigate(&mut self, dcol: i32, drow: i32, extend: bool, cx: &mut Context<Self>) {
        if self.state.view.is_empty() || self.state.columns.is_empty() {
            return;
        }
        let Some((row, col)) = self
            .state
            .current
            .or_else(|| self.state.first_visible_column().map(|c| (0, c)))
        else {
            return;
        };
        let max_row = self.state.view.len().saturating_sub(1) as i32;
        let new_row = (row as i32 + drow).clamp(0, max_row) as usize;
        let new_col = self.state.step_visible_column(col, dcol);
        if extend {
            let anchor = self.state.anchor.unwrap_or((row, col));
            self.state.select_range(anchor, (new_row, new_col), false, None);
            self.state.current = Some((new_row, new_col));
            self.state.ensure_cell_visible(new_row, new_col);
        } else {
            self.state.select_cell(new_row, new_col, false);
            self.state.ensure_cell_visible(new_row, new_col);
        }
        self.emit_selection(cx);
        cx.notify();
    }

    fn tab_move(&mut self, backward: bool, cx: &mut Context<Self>) {
        if self.state.view.is_empty() || self.state.columns.is_empty() {
            return;
        }
        let Some((row, col)) = self
            .state
            .current
            .or_else(|| self.state.first_visible_column().map(|c| (0, c)))
        else {
            return;
        };
        let next_col = self.state.step_visible_column(col, if backward { -1 } else { 1 });
        if next_col != col {
            self.state.select_cell(row, next_col, false);
            self.state.ensure_cell_visible(row, next_col);
        } else {
            let max_row = self.state.view.len().saturating_sub(1) as i32;
            let new_row = (row as i32 + if backward { -1 } else { 1 }).clamp(0, max_row) as usize;
            let target = if backward {
                self.state.columns.iter().rposition(|c| c.visible)
            } else {
                self.state.first_visible_column()
            };
            if let Some(target) = target {
                self.state.select_cell(new_row, target, false);
                self.state.ensure_cell_visible(new_row, target);
            }
        }
        self.emit_selection(cx);
        cx.notify();
    }
}

// ---- Element helpers -----------------------------------------------------

struct GridPalette {
    surface: Rgba,
    header_bg: Rgba,
    header_text: Rgba,
    text: Rgba,
    muted_text: Rgba,
    border: Rgba,
    divider: Rgba,
    hover_bg: Rgba,
    selected_bg: Rgba,
    highlighted_bg: Rgba,
    highlighted_hover_bg: Rgba,
    highlighted_selected_bg: Rgba,
    search_fill: Rgba,
    current_search_fill: Rgba,
    error_accent: Rgba,
    error_fill: Rgba,
    error_text: Rgba,
    link: Rgba,
    scrollbar_track: Rgba,
    scrollbar_thumb: Rgba,
    popover: Rgba,
    popover_fg: Rgba,
    accent: Rgba,
    dark: bool,
}

impl GridPalette {
    fn from_theme(theme: &UiTheme) -> Self {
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
}

fn grid_icon(icon: LucideIcon, size: f32, color: Rgba) -> Svg {
    lucide(icon).size(px(size)).flex_shrink_0().text_color(color)
}

fn grid_btn_content(icon: LucideIcon, label: impl Into<SharedString>, color: Rgba) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(4.))
        .child(grid_icon(icon, 12., color))
        .child(label.into())
}

fn tag_colors(kind: &str, dark: bool) -> (Rgba, Rgba) {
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

fn clean(text: &str) -> String {
    text.replace(['\r', '\n'], " ")
}

fn popup_at(x: f64, y: f64, body_top: f64, width: f64, viewport_w: f64, theme: &UiTheme) -> Div {
    let left = x.max(4.).min((viewport_w - width - 4.).max(4.));
    let top = (body_top + y).max(4.);
    div()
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

fn menu_item(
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

fn checkbox_box(checked: bool, indeterminate: bool, theme: &UiTheme) -> Div {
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

impl GridView {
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
        let hovered = row_hover;
        let highlighted = row.is_highlighted;
        let base = if highlighted {
            if selected {
                pal.highlighted_selected_bg
            } else if hovered {
                pal.highlighted_hover_bg
            } else {
                pal.highlighted_bg
            }
        } else if selected {
            pal.selected_bg
        } else if hovered {
            pal.hover_bg
        } else {
            pal.surface
        };
        let error = cell_error(row, key);
        let search = st.search_cell_state(view_row, col);
        let mut bg = base;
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
        if !self.popup_open() && !is_editing_cell {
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

    fn render_suggestions(&self, x: f64, y: f64, cell_w: f64, body_top: f64, theme: &UiTheme, pal: &GridPalette, cx: &mut Context<Self>) -> impl IntoElement + use<> {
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
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, window, cx| this.accept_suggestion(index, window, cx)))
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

    fn render_search_bar(&self, theme: &UiTheme, pal: &GridPalette, cx: &mut Context<Self>) -> Div {
        let has_search = self.state.has_search();
        let (current, total) = self.state.search_count();
        let count_label = if !has_search {
            String::new()
        } else if total == 0 {
            "无结果".to_string()
        } else if current == 0 {
            format!("{total} 行")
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
                        .on_click(cx.listener(|this, _, _, cx| this.replace_one(cx))),
                )
                .child(
                    Button::new("replace-all")
                        .variant(ButtonVariant::Secondary)
                        .size(ButtonSize::Xs)
                        .label("全部替换")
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
        let show_left_seam = st.layout.left_width > 0. && st.scroll_x > 0.5;
        let show_right_seam = st.layout.right_width > 0. && st.scroll_x < st.layout.max_scroll_x() - 0.5;
        if show_left_seam {
            header = header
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
            let seam_x = (st.layout.viewport_width - st.layout.right_width).max(0.);
            header = header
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
            if bounds_cell.get() != bounds {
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
        let selected_rows: HashSet<usize> = if st.selected.is_empty() {
            HashSet::new()
        } else {
            st.selected.iter().map(|&(r, _)| r).collect()
        };
        for view_row in range {
            let Some(source) = st.source_row(view_row) else { continue; };
            let Some(row) = self.rows.get(source) else { continue; };
            let y = view_row as f64 * ROW_HEIGHT - st.scroll_y;
            let row_selected = selected_rows.contains(&view_row);
            let row_hover = st.hover.is_some_and(|(r, _)| r == view_row);
            let row_bg = if row.is_highlighted {
                if row_selected {
                    pal.highlighted_selected_bg
                } else if row_hover {
                    pal.highlighted_hover_bg
                } else {
                    pal.highlighted_bg
                }
            } else if row_selected {
                pal.selected_bg
            } else if row_hover {
                pal.hover_bg
            } else {
                pal.surface
            };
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

        let show_left_seam = st.layout.left_width > 0. && st.scroll_x > 0.5;
        let show_right_seam = st.layout.right_width > 0. && st.scroll_x < st.layout.max_scroll_x() - 0.5;
        if show_left_seam {
            body = body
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
            let seam_x = (st.layout.viewport_width - st.layout.right_width).max(0.);
            body = body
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

        // Scrollbars.
        let v_max = st.max_scroll_y();
        if v_max > 0. {
            let track = (st.viewport_h - SCROLLBAR).max(1.);
            let thumb = self.scrollbar_thumb_v();
            let travel = (track - thumb).max(1.);
            let top = (st.scroll_y / v_max * travel).clamp(0., travel);
            body = body.child(
                div()
                    .absolute()
                    .right_0()
                    .top_0()
                    .w(px(SCROLLBAR as f32))
                    .h(px(track as f32))
                    .bg(pal.scrollbar_track),
            );
            body = body.child(
                div()
                    .absolute()
                    .right(px(2.))
                    .top(px(top as f32))
                    .w(px((SCROLLBAR - 4.) as f32))
                    .h(px(thumb as f32))
                    .rounded(px(9999.))
                    .bg(pal.scrollbar_thumb),
            );
        }
        let h_max = st.layout.max_scroll_x();
        if h_max > 0. {
            let track = (st.viewport_w - SCROLLBAR).max(1.);
            let thumb = self.scrollbar_thumb_h();
            let travel = (track - thumb).max(1.);
            let left = (st.scroll_x / h_max * travel).clamp(0., travel);
            body = body.child(
                div()
                    .absolute()
                    .left_0()
                    .bottom_0()
                    .w(px(track as f32))
                    .h(px(SCROLLBAR as f32))
                    .bg(pal.scrollbar_track),
            );
            body = body.child(
                div()
                    .absolute()
                    .left(px(left as f32))
                    .bottom(px(2.))
                    .w(px(thumb as f32))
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

    fn backdrop(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        div()
            .id("grid-popup-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| this.close_popups(window, cx)))
            .on_mouse_down(MouseButton::Right, cx.listener(|this, _, window, cx| this.close_popups(window, cx)))
    }

    fn render_context_menu(&self, menu: &ContextMenu, body_top: f64, theme: &UiTheme, pal: &GridPalette, cx: &mut Context<Self>) -> Div {
        let highlighted = self.rows.get(menu.source).is_some_and(|r| r.is_highlighted);
        let has_targets = !self.state.selected.is_empty();
        let error_hover = theme.control().destructive_background;
        let mut m = popup_at(menu.x, menu.y, body_top, 196., self.state.viewport_w, theme)
            .flex()
            .flex_col()
            .py(px(4.))
            .child(menu_item("menu-copy", LucideIcon::Copy, "复制", true, pal, theme, cx.listener(|this, _, _, cx| {
                if let Some(m) = this.state.context_menu.take() {
                    this.copy_row(m.source, cx);
                }
            })))
            .child(menu_item("menu-uppercase", LucideIcon::CaseSensitive, "大写", true, pal, theme, cx.listener(|this, _, _, cx| {
                if let Some(m) = this.state.context_menu.take() {
                    this.uppercase_targets(m.source, cx);
                }
            })))
            .child(menu_item(
                "menu-highlight",
                LucideIcon::Highlighter,
                if highlighted { "取消高亮" } else { "高亮" },
                true,
                pal,
                theme,
                cx.listener(|this, _, _, cx| {
                    if let Some(m) = this.state.context_menu.take() {
                        this.toggle_highlight(m.source, cx);
                    }
                }),
            ))
            .child(div().h(px(1.)).bg(pal.divider).my(px(4.)))
            .child(menu_item("menu-adjust-x", LucideIcon::SlidersHorizontal, "批量修改选中行 X", has_targets, pal, theme, cx.listener(|this, _, window, cx| {
                if let Some(m) = this.state.context_menu.take() {
                    let ids = this.context_target_ids(m.source);
                    this.open_adjust(AdjustOp::X, ids, window, cx);
                }
            })))
            .child(menu_item("menu-adjust-y", LucideIcon::SlidersHorizontal, "批量修改选中行 Y", has_targets, pal, theme, cx.listener(|this, _, window, cx| {
                if let Some(m) = this.state.context_menu.take() {
                    let ids = this.context_target_ids(m.source);
                    this.open_adjust(AdjustOp::Y, ids, window, cx);
                }
            })))
            .child(div().h(px(1.)).bg(pal.divider).my(px(4.)));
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
                .text_color(pal.error_text)
                .cursor_pointer()
                .hover(move |s| s.bg(error_hover))
                .on_click(cx.listener(|this, _, _, cx| this.delete_selected(cx)))
                .child(grid_icon(LucideIcon::Trash2, 13., pal.error_text))
                .child("删除"),
        );
        m
    }

    fn render_header_menu(&self, anchor: (f64, f64), body_top: f64, theme: &UiTheme, pal: &GridPalette, cx: &mut Context<Self>) -> Div {
        popup_at(anchor.0, anchor.1, body_top, 176., self.state.viewport_w, theme)
            .flex()
            .flex_col()
            .py(px(4.))
            .child(menu_item("header-columns", LucideIcon::Columns3, "列选择", true, pal, theme, cx.listener(|this, _, _, cx| {
                this.state.header_menu = None;
                this.state.column_chooser = true;
                cx.notify();
            })))
            .child(menu_item("header-clear-filters", LucideIcon::FunnelX, "取消所有筛选", true, pal, theme, cx.listener(|this, _, window, cx| {
                this.state.header_menu = None;
                this.clear_all_filters(window, cx);
            })))
    }

    fn render_column_chooser(&self, body_top: f64, theme: &UiTheme, pal: &GridPalette, cx: &mut Context<Self>) -> Div {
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
        popup_at(x, 0., body_top, 232., self.state.viewport_w, theme)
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

    fn render_combo_popup(&self, popup: &ComboPopup, body_top: f64, theme: &UiTheme, pal: &GridPalette, cx: &mut Context<Self>) -> Div {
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
                    .on_click(cx.listener(move |this, _, _, cx| this.choose_combo(shape, cx)))
                    .child(div().w(px(14.)).flex().items_center().justify_center().when(selected, |d| {
                        d.child(grid_icon(LucideIcon::Check, 12., pal.link))
                    }))
                    .child(div().child(*shape)),
            );
        }
        popup_at(popup.x, popup.y, body_top, 168., self.state.viewport_w, theme).child(list)
    }

    fn render_filter_popup(&self, popup: &FilterPopup, body_top: f64, theme: &UiTheme, pal: &GridPalette, cx: &mut Context<Self>) -> Div {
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
        let visible: Vec<String> = popup.visible_values().into_iter().cloned().collect();
        let mut list = div().id("filter-value-list").flex().flex_col().py(px(4.)).max_h(px(190.)).overflow_y_scroll();
        if visible.is_empty() {
            list = list.child(div().px(px(10.)).py(px(6.)).text_color(pal.muted_text).child("没有匹配的值"));
        }
        for (i, value) in visible.iter().enumerate() {
            let key = value.to_lowercase();
            let checked = popup.checked.contains(&key);
            let display = if value.is_empty() { "(空白)".to_string() } else { clean(value) };
            let toggle_key = key.clone();
            list = list.child(
                div()
                    .id(("filter-item", i))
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
        popup_at(popup.x, popup.y, body_top, 286., self.state.viewport_w, theme)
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
                            .on_click(cx.listener(|this, _, _, cx| this.clear_filter_popup(cx))),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("filter-ok")
                            .variant(ButtonVariant::Default)
                            .size(ButtonSize::Xs)
                            .label("确定")
                            .on_click(cx.listener(|this, _, _, cx| this.apply_filter(cx))),
                    ),
            )
    }

    fn render_adjust_dialog(&self, dialog: &AdjustDialog, theme: &UiTheme, pal: &GridPalette, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let left = ((self.state.viewport_w - 340.) / 2.).max(12.);
        div()
            .id("adjust-backdrop")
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
                                    .on_click(cx.listener(|this, _, _, cx| this.confirm_adjust(cx))),
                            ),
                    ),
            )
    }
}

impl Render for GridView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = UiTheme::read(cx).clone();
        let pal = GridPalette::from_theme(&theme);
        let body_top = SEARCH_BAR_HEIGHT + if self.replace_open { REPLACE_BAR_HEIGHT } else { 0. } + HEADER_HEIGHT;
        if let Some(popup) = &mut self.state.filter_popup {
            popup.search = popup.search_input.read(cx).value().to_string();
        }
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

        if self.popup_open() && self.state.adjust.is_none() {
            root = root.child(self.backdrop(cx));
        }
        if let Some(menu) = &self.state.context_menu {
            root = root.child(self.render_context_menu(menu, body_top, &theme, &pal, cx));
        }
        if let Some(anchor) = self.state.header_menu {
            root = root.child(self.render_header_menu(anchor, body_top, &theme, &pal, cx));
        }
        if self.state.column_chooser {
            root = root.child(self.render_column_chooser(body_top, &theme, &pal, cx));
        }
        if let Some(popup) = &self.state.combo_popup {
            root = root.child(self.render_combo_popup(popup, body_top, &theme, &pal, cx));
        }
        if let Some(popup) = &self.state.filter_popup {
            root = root.child(self.render_filter_popup(popup, body_top, &theme, &pal, cx));
        }
        if let Some(dialog) = &self.state.adjust {
            root = root.child(self.render_adjust_dialog(dialog, &theme, &pal, cx));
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
