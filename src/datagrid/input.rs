//! Pointer, scroll, scrollbar, and keyboard input handling for `GridView`.

use gpui_kit::*;
use gpuicn::input::{InputEvent, InputState};

use super::{
    ActivePopup, CellVal, ContextMenu, DragSelect, GridEvent, GridView, ROW_HEIGHT, Region,
    ResizeState, ScrollbarDrag, ScrubState, WidthSpec,
    palette::ScrollbarMetrics,
    view::{FILTER_ZONE, RESIZE_HANDLE, SCROLLBAR, SUGGEST_VISIBLE},
};

impl GridView {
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

    // ---- Header ----------------------------------------------------------

    pub(super) fn header_mouse_down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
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
        if filterable && x >= cx0 + cw - FILTER_ZONE && x < cx0 + cw - RESIZE_HANDLE {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("输入筛选内容..."));
            let sub = cx.subscribe_in(&input, window, |this, entity, event, window, cx| match event {
                InputEvent::Change => {
                    if let Some(ActivePopup::Filter(popup)) = &mut this.state.popup {
                        popup.search = entity.read(cx).value().to_string();
                        popup.rebuild_filtered();
                    }
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.apply_filter(window, cx),
                _ => {}
            });
            let popup_w = 286.;
            let px = cx0.min((self.state.viewport_w - popup_w).max(0.)).max(0.);
            self.state.open_filter_popup(&self.rows, col, px, 0., input.clone());
            if matches!(self.state.popup, Some(ActivePopup::Filter(_))) {
                self.popup_sub = Some(sub);
                input.update(cx, |s, cx| s.focus(window, cx));
            }
            cx.notify();
        }
    }

    pub(super) fn header_mouse_right(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.editing.is_some() {
            self.commit_edit(window, cx);
        }
        self.focus_grid(window, cx);
        let (x, _) = self.local_header(e.position);
        self.popup_sub = None;
        self.state.popup = Some(ActivePopup::Header(x, 0.));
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

    pub(super) fn body_mouse_down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.popup.is_some() && !matches!(self.state.popup, Some(ActivePopup::Adjust(_))) {
            self.close_popups(window, cx);
            return;
        }
        let (x, y) = self.local_body(e.position);
        // Check inline editor hit BEFORE focusing the grid so clicking inside the input
        // does not fire Blur -> commit_edit and break caret placement.
        if let Some(session) = &self.state.editing {
            if let Some((ex, ey, ew, eh)) = self.state.cell_rect(session.row, session.col) {
                let is_scrollable = matches!(
                    self.state.layout.regions.get(session.col),
                    Some(Region::Scrollable)
                );
                let (vis_l, vis_r) = if is_scrollable {
                    (
                        ex.max(self.state.layout.left_width),
                        (ex + ew).min(self.state.viewport_w - self.state.layout.right_width),
                    )
                } else {
                    (ex, ex + ew)
                };
                if vis_r > vis_l && x >= vis_l && x <= vis_r && y >= ey && y <= ey + eh {
                    let input = session.input.clone();
                    input.update(cx, |s, cx| s.focus(window, cx));
                    return;
                }
            }
        }
        self.focus_grid(window, cx);
        if self.state.editing.is_some() && !self.commit_edit_inner(true, window, cx).0 {
            return;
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

        let numeric = key.is_number() && !self.state.columns[col].read_only && !self.read_only;
        if numeric {
            if let Some(source) = self.state.source_row(row) {
                if let Some(r) = self.rows.get(source) {
                    if let CellVal::Int(v) = key.value(r) {
                        self.state.scrub = Some(ScrubState {
                            source,
                            col,
                            start_x: x,
                            start_value: v,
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
            });
        }
        self.emit_selection(cx);
        cx.notify();
    }

    pub(super) fn body_right_down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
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
                self.popup_sub = None;
                self.state.popup = Some(ActivePopup::Context(ContextMenu { x, y, source }));
            }
        }
        cx.notify();
    }

    pub(super) fn root_mouse_move(&mut self, e: &MouseMoveEvent, _window: &mut Window, cx: &mut Context<Self>) {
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
                let changed = !matches!(self.state.columns[col].width, WidthSpec::Pixels(prev) if (prev - width).abs() < 0.1);
                if changed {
                    self.state.columns[col].width = WidthSpec::Pixels(width);
                    self.state.relayout();
                    cx.notify();
                }
            }
            return;
        }
        if self.state.scrub.is_some() {
            if e.pressed_button != Some(MouseButton::Left) {
                let moved = self.state.scrub.take().is_some_and(|s| s.moved);
                if moved {
                    self.state.refresh(&self.rows);
                }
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
                    if self.state.current != Some(cell) {
                        let base = self.state.drag.as_ref().map(|d| d.base.clone());
                        self.state.select_range(anchor, cell, append, base.as_ref());
                        self.state.current = Some(cell);
                        cx.notify();
                    }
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
            let prev_x = self.state.scroll_x;
            let prev_y = self.state.scroll_y;
            match scroll {
                ScrollbarDrag::Vertical { start_y, start_offset } => {
                    let max = self.state.max_scroll_y();
                    let m = ScrollbarMetrics::compute(
                        self.state.viewport_h,
                        self.state.view.len() as f64 * ROW_HEIGHT,
                        self.state.scroll_y,
                        max,
                        SCROLLBAR,
                    );
                    self.state.scroll_y = (start_offset + (y - start_y) / m.travel * max).clamp(0., max);
                }
                ScrollbarDrag::Horizontal { start_x, start_offset } => {
                    let max = self.state.layout.max_scroll_x();
                    let m = ScrollbarMetrics::compute(
                        self.state.viewport_w,
                        self.state.layout.scroll_width,
                        self.state.scroll_x,
                        max,
                        SCROLLBAR,
                    );
                    self.state.scroll_x = (start_offset + (x - start_x) / m.travel * max).clamp(0., max);
                }
            }
            if (self.state.scroll_x - prev_x).abs() > 0.01 || (self.state.scroll_y - prev_y).abs() > 0.01 {
                cx.notify();
            }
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

    pub(super) fn finish_pointer(&mut self, cx: &mut Context<Self>) {
        let moved = self.state.scrub.as_ref().is_some_and(|s| s.moved);
        let had_drag = self.state.drag.is_some();
        let had = had_drag
            || self.state.scrub.is_some()
            || self.state.resize.is_some()
            || self.state.scrollbar_drag.is_some();
        self.state.drag = None;
        self.state.scrub = None;
        self.state.resize = None;
        self.state.scrollbar_drag = None;
        if moved {
            self.state.refresh(&self.rows);
            cx.emit(GridEvent::Message { text: "已调整数值".into(), error: false });
        }
        if had_drag {
            self.emit_selection(cx);
        }
        if had {
            cx.notify();
        }
    }

    pub(super) fn body_scroll(&mut self, e: &ScrollEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let (dx, dy) = match e.delta {
            ScrollDelta::Pixels(p) => (f64::from(f32::from(p.x)), f64::from(f32::from(p.y))),
            ScrollDelta::Lines(p) => (f64::from(p.x) * 24., f64::from(p.y) * ROW_HEIGHT),
        };
        if dx == 0. && dy == 0. {
            return;
        }
        let closed_popup = if matches!(
            self.state.popup,
            Some(ActivePopup::Context(_) | ActivePopup::Combo(_) | ActivePopup::Header(_, _))
        ) {
            self.state.popup = None;
            self.popup_sub = None;
            true
        } else {
            false
        };
        let prev_x = self.state.scroll_x;
        let prev_y = self.state.scroll_y;
        self.state.scroll_by(-dx, -dy);
        if closed_popup
            || (self.state.scroll_x - prev_x).abs() > 0.01
            || (self.state.scroll_y - prev_y).abs() > 0.01
        {
            cx.notify();
        }
    }

    fn scrollbar_press(&mut self, x: f64, y: f64, cx: &mut Context<Self>) -> bool {
        let v_max = self.state.max_scroll_y();
        if v_max > 0. {
            let m = ScrollbarMetrics::compute(
                self.state.viewport_h,
                self.state.view.len() as f64 * ROW_HEIGHT,
                self.state.scroll_y,
                v_max,
                SCROLLBAR,
            );
            if x >= self.state.viewport_w - SCROLLBAR && y <= m.track {
                if y >= m.offset && y <= m.offset + m.thumb {
                    self.state.scrollbar_drag = Some(ScrollbarDrag::Vertical { start_y: y, start_offset: self.state.scroll_y });
                } else {
                    let target = ((y - m.thumb / 2.) / m.travel * v_max).clamp(0., v_max);
                    self.state.scroll_y = target;
                    self.state.scrollbar_drag = Some(ScrollbarDrag::Vertical { start_y: y, start_offset: target });
                }
                cx.notify();
                return true;
            }
        }
        let h_max = self.state.layout.max_scroll_x();
        if h_max > 0. {
            let m = ScrollbarMetrics::compute(
                self.state.viewport_w,
                self.state.layout.scroll_width,
                self.state.scroll_x,
                h_max,
                SCROLLBAR,
            );
            if y >= self.state.viewport_h - SCROLLBAR && x <= m.track {
                if x >= m.offset && x <= m.offset + m.thumb {
                    self.state.scrollbar_drag = Some(ScrollbarDrag::Horizontal { start_x: x, start_offset: self.state.scroll_x });
                } else {
                    let target = ((x - m.thumb / 2.) / m.travel * h_max).clamp(0., h_max);
                    self.state.scroll_x = target;
                    self.state.scrollbar_drag = Some(ScrollbarDrag::Horizontal { start_x: x, start_offset: target });
                }
                cx.notify();
                return true;
            }
        }
        false
    }

    // ---- Keyboard --------------------------------------------------------

    pub(super) fn capture_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = e.keystroke.key.as_str();
        let mods = &e.keystroke.modifiers;

        if key == "escape"
            && (self.search_input.read(cx).focus_handle(cx).is_focused(window)
                || self.replace_input.read(cx).focus_handle(cx).is_focused(window))
        {
            if self.replace_input.read(cx).focus_handle(cx).is_focused(window) {
                self.replace_open = false;
            }
            self.focus_grid(window, cx);
            cx.notify();
            cx.stop_propagation();
            return;
        }

        if self.state.editing.is_none() {
            return;
        }

        if self.state.suggestions.is_empty() {
            if key == "tab" {
                if self.commit_edit(window, cx) {
                    self.tab_move(mods.shift, cx);
                }
                cx.stop_propagation();
            }
            return;
        }

        match key {
            "down" | "up" => {
                let len = self.state.suggestions.len();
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
                if next < self.state.suggest_scroll {
                    self.state.suggest_scroll = next;
                } else if next >= self.state.suggest_scroll + SUGGEST_VISIBLE {
                    self.state.suggest_scroll = next + 1 - SUGGEST_VISIBLE;
                }
                cx.notify();
                cx.stop_propagation();
            }
            "enter" => {
                if let Some(index) = self.state.suggest_index {
                    self.accept_suggestion(index, window, cx);
                    cx.stop_propagation();
                }
            }
            "tab" => {
                if let Some(index) = self.state.suggest_index {
                    self.accept_suggestion(index, window, cx);
                } else if self.commit_edit(window, cx) {
                    self.tab_move(mods.shift, cx);
                }
                cx.stop_propagation();
            }
            "escape" => {
                self.state.clear_suggestions();
                cx.notify();
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    pub(super) fn key_down(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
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
            if self.state.popup.is_some() {
                self.close_popups(window, cx);
                cx.stop_propagation();
                return;
            }
        }
        if self.state.popup.is_some() {
            return;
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
                    self.clear_selected(cx);
                    cx.stop_propagation();
                    return;
                }
                "z" => {
                    if !self.read_only {
                        cx.emit(if mods.shift { GridEvent::Redo } else { GridEvent::Undo });
                    }
                    cx.stop_propagation();
                    return;
                }
                "y" => {
                    if !self.read_only {
                        cx.emit(GridEvent::Redo);
                    }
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
            "home" | "end" => {
                if let Some((row, col)) = self.state.current {
                    let target = if key == "home" {
                        self.state.first_visible_column()
                    } else {
                        self.state.columns.iter().rposition(|c| c.visible)
                    };
                    if let Some(target) = target {
                        if mods.shift {
                            let anchor = self.state.anchor.unwrap_or((row, col));
                            self.state.select_range(anchor, (row, target), false, None);
                            self.state.current = Some((row, target));
                        } else {
                            self.state.select_cell(row, target, false);
                        }
                        self.state.ensure_cell_visible(row, target);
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
                    if !self.read_only
                        && !mods.control
                        && !mods.alt
                        && !mods.platform
                        && !ch.is_empty()
                        && ch != " "
                        && !ch.chars().any(char::is_control)
                    {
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
