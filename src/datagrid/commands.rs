//! Editing, clipboard, selection, search/replace, filter, adjust, and column commands.

use std::collections::HashSet;
use std::num::IntErrorKind;

use gpui_kit::*;
use gpuicn::input::{InputEvent, InputState};

use crate::model::Row;

use super::{
    ActivePopup, AdjustDialog, AdjustOp, CellVal, ColKey, ColKind, ComboPopup, FilterMatchMode,
    GridEvent, GridView, ROW_HEIGHT, SuggestionItem,
};

/// Single-pass Unicode-safe case-insensitive replacement without indexing into
/// the original string using byte offsets computed from `.to_lowercase()`.
pub(super) fn replace_case_insensitive(
    haystack: &str,
    needle: &str,
    replacement: &str,
    first_only: bool,
) -> (String, usize) {
    if needle.is_empty() {
        return (haystack.to_owned(), 0);
    }
    let needle_lower: Vec<char> = needle.chars().flat_map(char::to_lowercase).collect();
    if needle_lower.is_empty() {
        return (haystack.to_owned(), 0);
    }
    let mut hay_lower: Vec<char> = Vec::with_capacity(haystack.len());
    // Byte span (start, end) in `haystack` for each lowered char.
    let mut hay_spans: Vec<(usize, usize)> = Vec::with_capacity(haystack.len());
    for (byte_idx, ch) in haystack.char_indices() {
        let end = byte_idx + ch.len_utf8();
        for lc in ch.to_lowercase() {
            hay_lower.push(lc);
            hay_spans.push((byte_idx, end));
        }
    }

    let n_len = needle_lower.len();
    if hay_lower.len() < n_len {
        return (haystack.to_owned(), 0);
    }

    let mut out = String::with_capacity(haystack.len());
    let mut count = 0usize;
    let mut cursor_byte = 0usize;
    let mut i = 0usize;
    while i + n_len <= hay_lower.len() {
        if hay_lower[i..i + n_len] == needle_lower[..] {
            let match_start = hay_spans[i].0;
            let match_end = hay_spans[i + n_len - 1].1;
            if match_start >= cursor_byte {
                out.push_str(&haystack[cursor_byte..match_start]);
                out.push_str(replacement);
                cursor_byte = match_end;
                count += 1;
                if first_only {
                    break;
                }
                i += n_len;
                continue;
            }
        }
        i += 1;
    }
    if count == 0 {
        return (haystack.to_owned(), 0);
    }
    out.push_str(&haystack[cursor_byte..]);
    (out, count)
}

pub(super) fn contains_case_insensitive(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let needle_lower: Vec<char> = needle.chars().flat_map(char::to_lowercase).collect();
    if needle_lower.is_empty() {
        return false;
    }
    let hay_lower: Vec<char> = haystack.chars().flat_map(char::to_lowercase).collect();
    hay_lower.windows(needle_lower.len()).any(|w| w == needle_lower.as_slice())
}

pub(super) fn parse_paste_bool(text: &str) -> Option<bool> {
    match text.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "y" | "yes" | "是" | "是的" => Some(true),
        "false" | "0" | "n" | "no" | "否" | "不是" => Some(false),
        _ => None,
    }
}

impl GridView {
    // ---- Host integration ------------------------------------------------

    pub fn set_read_only(&mut self, read_only: bool, cx: &mut Context<Self>) {
        if self.read_only == read_only {
            return;
        }
        self.read_only = read_only;
        if read_only {
            if self.state.editing.take().is_some() {
                self.edit_sub = None;
                self.state.clear_suggestions();
            }
            if matches!(
                self.state.popup,
                Some(ActivePopup::Adjust(_) | ActivePopup::Combo(_))
            ) {
                self.state.popup = None;
                self.popup_sub = None;
            }
            self.state.scrub = None;
        }
        cx.notify();
    }

    /// Replace rows while preserving selection by source index.
    pub fn set_rows(&mut self, rows: Vec<Row>, cx: &mut Context<Self>) {
        self.rows = rows;
        self.state.editing = None;
        self.edit_sub = None;
        self.state.clear_suggestions();
        self.state.popup = None;
        self.popup_sub = None;
        self.state.hover = None;
        self.state.hover_filter = None;
        self.state.hover_resize = None;
        self.state.drag = None;
        self.state.scrub = None;
        self.state.resize = None;
        self.state.scrollbar_drag = None;
        self.state.refresh(&self.rows);
        cx.notify();
    }

    /// Replace rows and reset selection, filters, search and scroll.
    pub fn reset(&mut self, rows: Vec<Row>, window: &mut Window, cx: &mut Context<Self>) {
        self.state.editing = None;
        self.edit_sub = None;
        self.state.clear_suggestions();
        self.state.popup = None;
        self.popup_sub = None;
        self.state.hover_filter = None;
        self.state.hover_resize = None;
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

    pub(super) fn emit_selection(&self, cx: &mut Context<Self>) {
        let source = self.state.current.and_then(|(r, _)| self.state.source_row(r));
        cx.emit(GridEvent::SelectionChanged { source });
    }

    /// Apply an edited copy of the rows, refresh the view and notify the host.
    pub(super) fn commit_rows(&mut self, rows: Vec<Row>, record: bool, message: impl Into<String>, cx: &mut Context<Self>) {
        let out = rows.clone();
        self.rows = rows;
        self.state.refresh(&self.rows);
        cx.emit(GridEvent::RowsChanged { rows: out, record, message: message.into() });
        cx.notify();
    }

    pub(super) fn focus_grid(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
    }

    pub(super) fn close_popups(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let had = self.state.popup.take().is_some();
        self.popup_sub = None;
        if had {
            self.focus_grid(window, cx);
            cx.notify();
        }
    }

    // ---- Cell actions ----------------------------------------------------

    pub(super) fn toggle_bool(&mut self, row: usize, col: usize, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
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

    pub(super) fn drag_scrub(&mut self, x: f64, cx: &mut Context<Self>) {
        if self.read_only {
            self.state.scrub = None;
            return;
        }
        let Some(scrub) = self.state.scrub.as_ref() else { return; };
        let (source, col, start_x, start_value, already_moved) =
            (scrub.source, scrub.col, scrub.start_x, scrub.start_value, scrub.moved);
        let delta = ((x - start_x) / 6.0).round() as i32;
        let Some(column) = self.state.columns.get(col) else { return; };
        let key = column.key;
        let ColKind::Number { step, min } = key.kind() else { return; };
        let mut value = start_value.saturating_add(delta.saturating_mul(step));
        if let Some(min) = min {
            value = value.max(min);
        }
        let Some(target) = self.rows.get_mut(source) else { return; };
        let current = match key.value(target) {
            CellVal::Int(v) => v,
            _ => return,
        };
        if value == current {
            return;
        }
        if key.set_value(target, &CellVal::Int(value)).is_ok() {
            if let Some(scrub) = self.state.scrub.as_mut() {
                scrub.moved = true;
            }
            cx.emit(GridEvent::RowsChanged {
                rows: self.rows.clone(),
                record: !already_moved,
                message: String::new(),
            });
            cx.notify();
        }
    }

    // ---- Editing ---------------------------------------------------------

    fn subscribe_edit(input: &Entity<InputState>, window: &mut Window, cx: &mut Context<Self>) -> Subscription {
        cx.subscribe_in(input, window, move |this, entity, event, window, cx| match event {
            InputEvent::PressEnter { .. } => {
                this.commit_edit(window, cx);
            }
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

    pub(super) fn begin_edit(&mut self, row: usize, col: usize, initial: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        let Some(source) = self.state.source_row(row) else { return; };
        let Some(column) = self.state.columns.get(col) else { return; };
        if !column.visible {
            return;
        }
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
        let text = initial.unwrap_or_else(|| key.edit_text(row_data));
        let input = cx.new(|cx| InputState::new(window, cx).default_value(text));
        self.edit_sub = Some(Self::subscribe_edit(&input, window, cx));
        input.update(cx, |s, cx| {
            let end = s.text().len();
            s.set_selected_range(end..end, cx);
            s.focus(window, cx);
        });
        self.state.editing = Some(super::EditSession { row, col, input: input.clone() });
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

    pub(super) fn accept_suggestion(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.state.suggestions.get(index).cloned() else { return; };
        let Some(session) = &self.state.editing else { return; };
        let input = session.input.clone();
        input.update(cx, |s, cx| s.set_value(item.content, window, cx));
        self.state.clear_suggestions();
        self.commit_edit(window, cx);
    }

    /// Commits any in-progress cell edit without emitting a duplicate `RowsChanged` event.
    /// Returns the updated rows only when a valid change actually occurred.
    pub fn flush_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Vec<Row>> {
        if self.state.editing.is_none() {
            return None;
        }
        let (valid, changed) = self.commit_edit_inner(false, window, cx);
        if valid && changed {
            Some(self.rows.clone())
        } else {
            None
        }
    }

    pub(super) fn commit_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.commit_edit_inner(true, window, cx).0
    }

    /// Returns `(valid, changed)`.
    pub(super) fn commit_edit_inner(&mut self, emit_event: bool, window: &mut Window, cx: &mut Context<Self>) -> (bool, bool) {
        let Some(session) = self.state.editing.take() else { return (true, false); };
        self.edit_sub = None;
        self.state.clear_suggestions();
        let text = session.input.read(cx).value().to_string();
        let Some(column) = self.state.columns.get(session.col) else {
            self.focus_grid(window, cx);
            return (true, false);
        };
        let key = column.key;
        let Some(source) = self.state.source_row(session.row) else {
            self.focus_grid(window, cx);
            return (true, false);
        };
        if self.read_only {
            self.focus_grid(window, cx);
            return (true, false);
        }
        let parsed = match key.kind() {
            ColKind::Number { .. } => key.parse_number(&text),
            _ => Ok(CellVal::Text(text)),
        };
        let result = parsed.and_then(|value| {
            let existing = self.rows.get(source).ok_or_else(|| "目标行不存在".to_string())?;
            let mut updated = existing.clone();
            key.set_value(&mut updated, &value)?;
            let changed = updated != *existing;
            Ok((updated, changed))
        });
        match result {
            Ok((updated, changed)) => {
                self.focus_grid(window, cx);
                if changed {
                    self.rows[source] = updated;
                    self.state.refresh(&self.rows);
                    if emit_event {
                        cx.emit(GridEvent::RowsChanged {
                            rows: self.rows.clone(),
                            record: true,
                            message: format!("已修改{}", key.header()),
                        });
                    }
                }
                cx.notify();
                (true, changed)
            }
            Err(message) => {
                let input = session.input.clone();
                self.edit_sub = Some(Self::subscribe_edit(&input, window, cx));
                input.update(cx, |s, cx| s.focus(window, cx));
                self.state.editing = Some(session);
                cx.emit(GridEvent::Message { text: message, error: true });
                cx.notify();
                (false, false)
            }
        }
    }

    pub(super) fn cancel_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.editing.take().is_none() {
            return;
        }
        self.edit_sub = None;
        self.state.clear_suggestions();
        self.focus_grid(window, cx);
        cx.notify();
    }

    fn open_combo(&mut self, row: usize, col: usize, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        let Some(source) = self.state.source_row(row) else { return; };
        let Some(row_data) = self.rows.get(source) else { return; };
        let key = self.state.columns[col].key;
        let Some((x, y, _, _)) = self.state.cell_rect(row, col) else { return; };
        let selected = key.display(row_data);
        self.popup_sub = None;
        self.state.popup = Some(ActivePopup::Combo(ComboPopup { row, col, x, y: y + ROW_HEIGHT, selected }));
        cx.notify();
    }

    pub(super) fn choose_combo(&mut self, shape: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            self.close_popups(window, cx);
            return;
        }
        let Some(ActivePopup::Combo(popup)) = self.state.popup.take() else { return; };
        self.popup_sub = None;
        let Some(source) = self.state.source_row(popup.row) else {
            self.focus_grid(window, cx);
            cx.notify();
            return;
        };
        let key = self.state.columns[popup.col].key;
        let next = CellVal::Text(shape.to_string());
        let changed = self.rows.get(source).is_some_and(|r| key.value(r) != next);
        if changed {
            let mut rows = self.rows.clone();
            if let Some(row) = rows.get_mut(source) {
                if key.set_value(row, &next).is_ok() {
                    self.focus_grid(window, cx);
                    self.commit_rows(rows, true, format!("已修改{}", key.header()), cx);
                    return;
                }
            }
        }
        self.focus_grid(window, cx);
        cx.notify();
    }

    // ---- Filters, search, replace ---------------------------------------

    pub(super) fn apply_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ActivePopup::Filter(popup)) = &mut self.state.popup {
            popup.search = popup.search_input.read(cx).value().to_string();
        }
        self.state.apply_filter_popup(&self.rows);
        self.popup_sub = None;
        self.focus_grid(window, cx);
        self.emit_selection(cx);
        cx.notify();
    }

    pub(super) fn clear_filter_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ActivePopup::Filter(popup)) = self.state.popup.take() else { return; };
        self.popup_sub = None;
        self.state.clear_filter(popup.col, &self.rows);
        self.focus_grid(window, cx);
        self.emit_selection(cx);
        cx.notify();
    }

    pub(super) fn toggle_filter_value(&mut self, key: &str, cx: &mut Context<Self>) {
        if let Some(ActivePopup::Filter(popup)) = &mut self.state.popup {
            if !popup.checked.remove(key) {
                popup.checked.insert(key.to_string());
            }
        }
        cx.notify();
    }

    pub(super) fn toggle_filter_all(&mut self, cx: &mut Context<Self>) {
        if let Some(ActivePopup::Filter(popup)) = &mut self.state.popup {
            let all = popup.all_visible_checked() == Some(true);
            for &idx in &popup.filtered {
                let key = &popup.values[idx].1;
                if all {
                    popup.checked.remove(key);
                } else {
                    popup.checked.insert(key.clone());
                }
            }
        }
        cx.notify();
    }

    pub(super) fn sort_filter_values(&mut self, ascending: bool, cx: &mut Context<Self>) {
        if let Some(ActivePopup::Filter(popup)) = &mut self.state.popup {
            popup.sort_values(ascending);
        }
        cx.notify();
    }

    pub(super) fn set_filter_mode(&mut self, mode: FilterMatchMode, cx: &mut Context<Self>) {
        if let Some(ActivePopup::Filter(popup)) = &mut self.state.popup {
            popup.match_mode = mode;
            popup.rebuild_filtered();
        }
        cx.notify();
    }

    pub(super) fn clear_all_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.popup = None;
        self.popup_sub = None;
        self.state.clear_all_filters(&self.rows);
        self.search_input.update(cx, |s, cx| s.set_value("", window, cx));
        self.emit_selection(cx);
        cx.notify();
    }

    pub(super) fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_input.update(cx, |s, cx| s.set_value("", window, cx));
        self.state.set_search(&self.rows, String::new());
        self.emit_selection(cx);
        cx.notify();
    }

    pub(super) fn step_search(&mut self, forward: bool, _window: &mut Window, cx: &mut Context<Self>) {
        if self.state.move_search_match(forward).is_some() {
            self.emit_selection(cx);
        }
        cx.notify();
    }

    pub(super) fn toggle_replace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
        if self.read_only {
            return;
        }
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

        if first_only {
            let source_set: HashSet<usize> = sources.iter().copied().collect();
            let mut replaced_at: Option<(usize, ColKey)> = None;

            if let Some((vr, vc)) = self.state.active_search_match()
                && let Some(source) = self.state.source_row(vr)
                && source_set.contains(&source)
                && let Some(col) = self.state.columns.get(vc)
                && keys.contains(&col.key)
                && let Some(row) = rows.get_mut(source)
            {
                let value = col.key.display(row);
                if contains_case_insensitive(&value, find) {
                    let (replaced, n) = replace_case_insensitive(&value, find, replacement, true);
                    if n > 0 && col.key.set_value(row, &CellVal::Text(replaced)).is_ok() {
                        count = n;
                        replaced_at = Some((source, col.key));
                    }
                }
            }

            if count == 0 {
                'outer: for &source in sources {
                    let Some(row) = rows.get_mut(source) else { continue; };
                    for &key in &keys {
                        let value = key.display(row);
                        if !contains_case_insensitive(&value, find) {
                            continue;
                        }
                        let (replaced, n) = replace_case_insensitive(&value, find, replacement, true);
                        if n > 0 && key.set_value(row, &CellVal::Text(replaced)).is_ok() {
                            count = n;
                            replaced_at = Some((source, key));
                            break 'outer;
                        }
                    }
                }
            }

            if count > 0 {
                self.commit_rows(rows, true, format!("已替换 {count} 处"), cx);
                // Advance active search match so self-containing replacements ("a" -> "ab") do not loop.
                if let Some((src, _)) = replaced_at
                    && self.state.active_search_match().and_then(|(vr, _)| self.state.source_row(vr)) == Some(src)
                {
                    if self.state.move_search_match(true).is_some() {
                        self.emit_selection(cx);
                    }
                }
                cx.notify();
            } else {
                cx.emit(GridEvent::Message { text: "未找到匹配内容".into(), error: false });
            }
            return;
        }

        for &source in sources {
            let Some(row) = rows.get_mut(source) else { continue; };
            for &key in &keys {
                let value = key.display(row);
                if !contains_case_insensitive(&value, find) {
                    continue;
                }
                let (replaced, n) = replace_case_insensitive(&value, find, replacement, false);
                if n > 0 && key.set_value(row, &CellVal::Text(replaced)).is_ok() {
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

    pub(super) fn replace_one(&mut self, cx: &mut Context<Self>) {
        let find = self.search_input.read(cx).value().to_string();
        let replacement = self.replace_input.read(cx).value().to_string();
        let sources = self.replace_scope_rows();
        self.replace_in_rows(&find, &replacement, &sources, true, cx);
    }

    pub(super) fn replace_all(&mut self, cx: &mut Context<Self>) {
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

    pub(super) fn select_all(&mut self, cx: &mut Context<Self>) {
        if self.state.view.is_empty() {
            return;
        }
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

    pub(super) fn copy_selection(&mut self, cx: &mut Context<Self>) {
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

    pub(super) fn paste(&mut self, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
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
                if !column.editable() {
                    continue;
                }
                let value = match key.kind() {
                    ColKind::Checkbox => match parse_paste_bool(cell) {
                        Some(b) => CellVal::Bool(b),
                        None => continue,
                    },
                    ColKind::Number { .. } => match key.parse_number(cell) {
                        Ok(v) => v,
                        Err(_) => continue,
                    },
                    _ => CellVal::Text(cell.to_string()),
                };
                if let Some(row) = rows.get_mut(source) {
                    if key.value(row) != value && key.set_value(row, &value).is_ok() {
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

    pub(super) fn clear_selected(&mut self, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        let cells: Vec<(usize, usize)> = self.state.selected.iter().copied().collect();
        if cells.is_empty() {
            return;
        }
        let mut rows = self.rows.clone();
        let mut changed = false;
        for (view_row, col) in cells {
            let Some(source) = self.state.source_row(view_row) else { continue; };
            let Some(column) = self.state.columns.get(col) else { continue; };
            if !column.visible || !matches!(column.kind, ColKind::Text) || column.read_only {
                continue;
            }
            if let Some(row) = rows.get_mut(source) {
                let before = column.key.value(row);
                if before != CellVal::Text(String::new())
                    && column.key.set_value(row, &CellVal::Text(String::new())).is_ok()
                {
                    changed = true;
                }
            }
        }
        if changed {
            self.commit_rows(rows, true, "已清除所选单元格", cx);
        }
    }

    pub(super) fn copy_row(&mut self, source: usize, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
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
            let shift = (width.round().clamp(0.0, i32::MAX as f64) as i32).saturating_add(10);
            copy.x = copy.x.saturating_add(shift);
        }
        copy.width = 0;
        copy.line = 1;
        copy.is_selected = false;
        copy.is_highlighted = false;
        let insert_at = (source + 1).min(self.rows.len());
        let mut rows = self.rows.clone();
        rows.insert(insert_at, copy);
        self.state.popup = None;
        self.popup_sub = None;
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

    pub(super) fn context_target_ids(&self, source: usize) -> Vec<String> {
        self.context_targets(source)
            .into_iter()
            .filter_map(|s| self.rows.get(s).map(|r| r.annotation_unique_id.clone()))
            .collect()
    }

    pub(super) fn uppercase_targets(&mut self, source: usize, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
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
        self.state.popup = None;
        self.popup_sub = None;
        if changed {
            self.commit_rows(rows, true, "已转为大写", cx);
        } else {
            cx.notify();
        }
    }

    pub(super) fn toggle_highlight(&mut self, source: usize, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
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
        self.state.popup = None;
        self.popup_sub = None;
        if changed {
            let message = if highlight { "已高亮选中行" } else { "已取消高亮" };
            self.commit_rows(rows, true, message, cx);
            self.emit_selection(cx);
        } else {
            cx.notify();
        }
    }

    pub(super) fn delete_selected(&mut self, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        let sources: HashSet<usize> = self.state.selected_source_rows().into_iter().collect();
        self.state.popup = None;
        self.popup_sub = None;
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

    pub(super) fn open_adjust(&mut self, op: AdjustOp, targets: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).default_value("0"));
        let sub = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.confirm_adjust(window, cx);
            }
        });
        self.popup_sub = Some(sub);
        self.state.popup = Some(ActivePopup::Adjust(AdjustDialog { op, input: input.clone(), targets, error: String::new() }));
        input.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    pub(super) fn cancel_adjust(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.popup = None;
        self.popup_sub = None;
        self.focus_grid(window, cx);
        cx.notify();
    }

    pub(super) fn confirm_adjust(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            self.cancel_adjust(window, cx);
            return;
        }
        let Some(ActivePopup::Adjust(dialog)) = self.state.popup.take() else { return; };
        let text = dialog.input.read(cx).value().trim().to_string();
        let offset = match text.parse::<i32>() {
            Ok(value) => value,
            Err(err) => {
                let message = match err.kind() {
                    IntErrorKind::PosOverflow | IntErrorKind::NegOverflow => "偏移量超出整数范围。",
                    IntErrorKind::Empty => "请输入偏移量。",
                    _ => "请输入有效整数。",
                };
                self.state.popup = Some(ActivePopup::Adjust(AdjustDialog { error: message.into(), ..dialog }));
                cx.notify();
                return;
            }
        };
        if offset == 0 {
            self.popup_sub = None;
            self.focus_grid(window, cx);
            cx.notify();
            return;
        }
        let mut rows = self.rows.clone();
        let target_ids: HashSet<&str> = dialog.targets.iter().map(String::as_str).collect();
        let mut overflow = false;
        for row in &mut rows {
            if !target_ids.contains(row.annotation_unique_id.as_str()) {
                continue;
            }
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
            self.state.popup = Some(ActivePopup::Adjust(AdjustDialog {
                error: "坐标更新会超出整数范围，未修改任何观测。".into(),
                ..dialog
            }));
            cx.notify();
            return;
        }
        self.popup_sub = None;
        self.focus_grid(window, cx);
        let message = format!("已{}", dialog.op.title());
        self.commit_rows(rows, true, message, cx);
    }

    pub(super) fn toggle_column(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(column) = self.state.columns.get_mut(index) else {
            return;
        };
        let next_visible = !column.visible;
        column.visible = next_visible;
        if !next_visible {
            self.state.selected.retain(|&(_, c)| c != index);
            if self.state.editing.as_ref().is_some_and(|e| e.col == index) {
                self.state.editing = None;
                self.edit_sub = None;
                self.state.clear_suggestions();
            }
            let fallback = self.state.first_visible_column();
            if self.state.current.is_some_and(|(_, c)| c == index) {
                self.state.current = self.state.current.and_then(|(r, _)| fallback.map(|c| (r, c)));
            }
            if self.state.anchor.is_some_and(|(_, c)| c == index) {
                self.state.anchor = self.state.anchor.and_then(|(r, _)| fallback.map(|c| (r, c)));
            }
        }
        self.state.relayout();
        self.state.refresh(&self.rows);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_paste_bool, replace_case_insensitive};

    #[test]
    fn replace_case_insensitive_handles_unicode_and_self_containing_replacement() {
        assert_eq!(
            replace_case_insensitive("Hello WORLD world", "world", "Rust", false),
            ("Hello Rust Rust".to_owned(), 2)
        );
        assert_eq!(
            replace_case_insensitive("aaa", "a", "ab", true),
            ("abaa".to_owned(), 1)
        );
        assert_eq!(
            replace_case_insensitive("aaa", "a", "ab", false),
            ("ababab".to_owned(), 3)
        );
        // Turkish dotted capital I lowercases to two chars in Unicode; must not panic.
        assert_eq!(
            replace_case_insensitive("İtest", "test", "OK", false),
            ("İOK".to_owned(), 1)
        );
        assert_eq!(
            replace_case_insensitive("NoMatch", "xyz", "abc", false),
            ("NoMatch".to_owned(), 0)
        );
    }

    #[test]
    fn parse_paste_bool_accepts_english_and_chinese_tokens() {
        assert_eq!(parse_paste_bool("true"), Some(true));
        assert_eq!(parse_paste_bool(" 1 "), Some(true));
        assert_eq!(parse_paste_bool("YES"), Some(true));
        assert_eq!(parse_paste_bool("是"), Some(true));
        assert_eq!(parse_paste_bool("false"), Some(false));
        assert_eq!(parse_paste_bool("0"), Some(false));
        assert_eq!(parse_paste_bool("no"), Some(false));
        assert_eq!(parse_paste_bool("否"), Some(false));
        assert_eq!(parse_paste_bool("maybe"), None);
    }
}
