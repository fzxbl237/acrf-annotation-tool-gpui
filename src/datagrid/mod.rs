//! Annotation grid state machine: columns, cell values, selection, filters,
//! search and transient popups. Rendering and event wiring live in `render.rs`.
#![allow(dead_code)]

mod layout;
mod render;

pub use layout::{GridLayout, Region};
pub use render::{GridEvent, GridView};

use std::collections::{HashMap, HashSet};

use gpui_kit::*;
use gpuicn::input::InputState;

use crate::model::{Row, SHAPES};

pub const ROW_HEIGHT: f64 = 32.;
pub const HEADER_HEIGHT: f64 = 34.;
pub const SEARCH_BAR_HEIGHT: f64 = 38.;
pub const STATUS_BAR_HEIGHT: f64 = 26.;
pub const DEFAULT_PANEL_HEIGHT: f64 = 320.;
pub const ROW_DRAG_HANDLE_WIDTH: f64 = 0.;

// Palette shared with the Avalonia DataGrid (DataGridBrushes).
pub const SURFACE: u32 = 0xffffff;
pub const HEADER_BG: u32 = 0xfafafb;
pub const SUBTLE: u32 = 0xf5f5f5;
pub const TEXT: u32 = 0x181d1f;
pub const HEADER_TEXT: u32 = 0x333333;
pub const MUTED_TEXT: u32 = 0x8c8c8c;
pub const BORDER: u32 = 0xd9d9d9;
pub const DIVIDER: u32 = 0xe5e7eb;
pub const HOVER_BG: u32 = 0xf5faff;
pub const SELECTED_BG: u32 = 0xe6f4ff;
pub const HIGHLIGHTED_BG: u32 = 0xfff1b8;
pub const HIGHLIGHTED_HOVER_BG: u32 = 0xffeb9e;
pub const HIGHLIGHTED_SELECTED_BG: u32 = 0xffe484;
pub const PRESSED_BG: u32 = 0xe0e0e0;
pub const LINK: u32 = 0x1677ff;
pub const SEARCH_FILL: u32 = 0xfff3b0;
pub const CURRENT_SEARCH_FILL: u32 = 0xffe082;
pub const ERROR_ACCENT: u32 = 0xff4d4f;
pub const ERROR_FILL: u32 = 0xfff2f0;
pub const ERROR_BORDER: u32 = 0xffccc7;
pub const ERROR_TEXT: u32 = 0xcf1322;
pub const WARNING_FILL: u32 = 0xfffbe6;
pub const WARNING_BORDER: u32 = 0xffe58f;
pub const WARNING_TEXT: u32 = 0xd48806;
pub const SUCCESS_FILL: u32 = 0xf6ffed;
pub const SUCCESS_BORDER: u32 = 0xb7eb8f;
pub const SUCCESS_TEXT: u32 = 0x389e0d;
pub const INFO_FILL: u32 = 0xe6f4ff;
pub const INFO_BORDER: u32 = 0x91caff;
pub const INFO_TEXT: u32 = 0x0958d9;

/// Column identifiers, mirroring the bindings configured in `AnnotationToolView.axaml`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ColKey {
    Form,
    Page,
    Kind,
    Var,
    Text,
    Annotation,
    Domain,
    Dotted,
    X,
    Y,
    Width,
    Line,
    CalloutEnabled,
    CalloutShape,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WidthSpec {
    Pixels(f64),
    Star(f64),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ColKind {
    Text,
    Tag,
    Checkbox,
    Combo(&'static [&'static str]),
    Number { step: i32, min: Option<i32> },
}

impl ColKind {
    pub fn is_editable_text(self) -> bool {
        !matches!(self, ColKind::Checkbox | ColKind::Combo(_) | ColKind::Tag)
    }
}

impl ColKey {
    pub const ALL: [ColKey; 14] = [
        ColKey::Form,
        ColKey::Page,
        ColKey::Kind,
        ColKey::Var,
        ColKey::Text,
        ColKey::Annotation,
        ColKey::Domain,
        ColKey::Dotted,
        ColKey::X,
        ColKey::Y,
        ColKey::Width,
        ColKey::Line,
        ColKey::CalloutEnabled,
        ColKey::CalloutShape,
    ];

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|&k| k == self).unwrap()
    }

    pub fn header(self) -> &'static str {
        match self {
            ColKey::Form => "Form名称",
            ColKey::Page => "页码",
            ColKey::Kind => "类型",
            ColKey::Var => "变量名称",
            ColKey::Text => "CRF文本",
            ColKey::Annotation => "注释文本",
            ColKey::Domain => "所属域",
            ColKey::Dotted => "虚线框",
            ColKey::X => "X",
            ColKey::Y => "Y",
            ColKey::Width => "宽度",
            ColKey::Line => "行数",
            ColKey::CalloutEnabled => "Callout显示",
            ColKey::CalloutShape => "Callout形状",
        }
    }

    pub fn width(self) -> WidthSpec {
        match self {
            ColKey::Form => WidthSpec::Star(1.),
            ColKey::Page => WidthSpec::Pixels(80.),
            ColKey::Kind => WidthSpec::Pixels(80.),
            ColKey::Var => WidthSpec::Star(1.),
            ColKey::Text => WidthSpec::Star(2.),
            ColKey::Annotation => WidthSpec::Star(2.),
            ColKey::Domain => WidthSpec::Pixels(120.),
            ColKey::Dotted => WidthSpec::Pixels(90.),
            ColKey::X | ColKey::Y | ColKey::Width | ColKey::Line => WidthSpec::Pixels(80.),
            ColKey::CalloutEnabled => WidthSpec::Pixels(100.),
            ColKey::CalloutShape => WidthSpec::Pixels(140.),
        }
    }

    pub fn min_width(self) -> f64 {
        match self {
            ColKey::Form => 150.,
            ColKey::Page => 60.,
            ColKey::Kind => 80.,
            ColKey::Var => 120.,
            ColKey::Text => 180.,
            ColKey::Annotation => 180.,
            ColKey::Domain => 120.,
            ColKey::Dotted => 90.,
            ColKey::X | ColKey::Y | ColKey::Width | ColKey::Line => 80.,
            ColKey::CalloutEnabled => 100.,
            ColKey::CalloutShape => 140.,
        }
    }

    pub fn kind(self) -> ColKind {
        match self {
            ColKey::Kind => ColKind::Tag,
            ColKey::Dotted | ColKey::CalloutEnabled => ColKind::Checkbox,
            ColKey::Page => ColKind::Number { step: 1, min: Some(1) },
            ColKey::X | ColKey::Y => ColKind::Number { step: 10, min: None },
            ColKey::Width => ColKind::Number { step: 10, min: Some(0) },
            ColKey::Line => ColKind::Number { step: 1, min: Some(1) },
            ColKey::CalloutShape => ColKind::Combo(&SHAPES),
            _ => ColKind::Text,
        }
    }

    pub fn read_only(self) -> bool {
        matches!(self, ColKey::Page | ColKey::Kind)
    }

    pub fn frozen(self) -> bool {
        matches!(self, ColKey::Form)
    }

    pub fn filterable(self) -> bool {
        !matches!(self, ColKey::Dotted | ColKey::CalloutEnabled)
    }

    pub fn show_tooltip(self) -> bool {
        matches!(self, ColKey::Var | ColKey::Text)
    }

    pub fn searchable(self) -> bool {
        !matches!(self.kind(), ColKind::Checkbox)
    }

    pub fn is_bool(self) -> bool {
        matches!(self.kind(), ColKind::Checkbox)
    }

    pub fn is_number(self) -> bool {
        matches!(self.kind(), ColKind::Number { .. })
    }

    /// Text shown inside a cell.
    pub fn display(self, row: &Row) -> String {
        match self {
            ColKey::Form => row.form_name.clone().unwrap_or_default(),
            ColKey::Page => row.page_num.to_string(),
            ColKey::Kind => row.kind.clone(),
            ColKey::Var => row.var_name.clone(),
            ColKey::Text => row.text.clone(),
            ColKey::Annotation => row.annotation_text.clone(),
            ColKey::Domain => row.annotation_text_domain.clone(),
            ColKey::Dotted => row.annotation_dotted.to_string(),
            ColKey::X => row.x.to_string(),
            ColKey::Y => row.y.to_string(),
            ColKey::Width => row.width.to_string(),
            ColKey::Line => row.line.to_string(),
            ColKey::CalloutEnabled => row.callout.callout_enabled.to_string(),
            ColKey::CalloutShape => row.callout.callout_shape.clone(),
        }
    }

    /// Initial text for the inline editor.
    pub fn edit_text(self, row: &Row) -> String {
        self.display(row)
    }

    pub fn value(self, row: &Row) -> CellVal {
        match self.kind() {
            ColKind::Checkbox => CellVal::Bool(match self {
                ColKey::Dotted => row.annotation_dotted,
                _ => row.callout.callout_enabled,
            }),
            ColKind::Number { .. } => CellVal::Int(match self {
                ColKey::Page => row.page_num,
                ColKey::X => row.x,
                ColKey::Y => row.y,
                ColKey::Width => row.width,
                ColKey::Line => row.line,
                _ => 0,
            }),
            _ => CellVal::Text(self.display(row)),
        }
    }

    /// Validate and apply an edited value to a row.
    pub fn set_value(self, row: &mut Row, value: &CellVal) -> Result<(), String> {
        match (self.kind(), value) {
            (ColKind::Checkbox, CellVal::Bool(v)) => {
                match self {
                    ColKey::Dotted => row.annotation_dotted = *v,
                    ColKey::CalloutEnabled => row.callout.callout_enabled = *v,
                    _ => {}
                }
                Ok(())
            }
            (ColKind::Number { min, .. }, CellVal::Int(v)) => {
                if let Some(min) = min {
                    if *v < min {
                        return Err(format!("{} 不能小于 {}", self.header(), min));
                    }
                }
                match self {
                    ColKey::Page => {
                        if *v < 1 {
                            return Err("页码必须为正整数".into());
                        }
                        row.page_num = *v;
                    }
                    ColKey::X => row.x = *v,
                    ColKey::Y => row.y = *v,
                    ColKey::Width => row.width = *v,
                    ColKey::Line => row.line = *v,
                    _ => {}
                }
                Ok(())
            }
            (_, CellVal::Text(text)) => {
                let text = text.to_string();
                match self {
                    ColKey::Form => row.form_name = Some(text),
                    ColKey::Kind => row.kind = text,
                    ColKey::Var => row.var_name = text,
                    ColKey::Text => row.text = text,
                    ColKey::Annotation => row.annotation_text = text,
                    ColKey::Domain => row.annotation_text_domain = text,
                    ColKey::CalloutShape => {
                        if !SHAPES.contains(&text.as_str()) {
                            return Err("无效的 Callout 形状".into());
                        }
                        row.callout.callout_shape = text;
                    }
                    _ => return Err("该列不可编辑".into()),
                }
                Ok(())
            }
            _ => Err("单元格值类型不匹配".into()),
        }
    }

    /// Parse user input for a numeric column.
    pub fn parse_number(self, text: &str) -> Result<CellVal, String> {
        let trimmed = text.trim();
        let parsed = trimmed
            .parse::<i32>()
            .map_err(|_| format!("{} 必须为整数", self.header()))?;
        if let ColKind::Number { min: Some(min), .. } = self.kind() {
            if parsed < min {
                return Err(format!("{} 不能小于 {}", self.header(), min));
            }
        }
        Ok(CellVal::Int(parsed))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum CellVal {
    Text(String),
    Int(i32),
    Bool(bool),
}

impl CellVal {
    pub fn as_text(&self) -> String {
        match self {
            CellVal::Text(s) => s.clone(),
            CellVal::Int(n) => n.to_string(),
            CellVal::Bool(b) => b.to_string(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Column {
    pub key: ColKey,
    pub header: &'static str,
    pub width: WidthSpec,
    pub min_width: f64,
    pub kind: ColKind,
    pub read_only: bool,
    pub frozen: bool,
    pub visible: bool,
    pub filterable: bool,
    pub show_tooltip: bool,
}

impl Column {
    pub fn new(key: ColKey) -> Self {
        Self {
            key,
            header: key.header(),
            width: key.width(),
            min_width: key.min_width(),
            kind: key.kind(),
            read_only: key.read_only(),
            frozen: key.frozen(),
            visible: true,
            filterable: key.filterable(),
            show_tooltip: key.show_tooltip(),
        }
    }

    pub fn editable(&self) -> bool {
        !self.read_only && !matches!(self.kind, ColKind::Tag)
    }
}

pub fn default_columns() -> Vec<Column> {
    ColKey::ALL.iter().map(|&key| Column::new(key)).collect()
}

/// Domain validation mirroring `Annotation.NeedsAnnotationTextDomain`.
pub fn row_error(row: &Row) -> Option<&'static str> {
    let text = row.annotation_text.trim();
    if !text.is_empty() && !text.eq_ignore_ascii_case("[NOT SUBMITTED]") && row.annotation_text_domain.trim().is_empty() {
        Some("注释文本不为空时，所属域不能为空")
    } else {
        None
    }
}

pub fn cell_error(row: &Row, key: ColKey) -> Option<&'static str> {
    if key == ColKey::Domain {
        row_error(row)
    } else {
        None
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SuggestionItem {
    pub content: String,
    pub description: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FilterMatchMode {
    #[default]
    Contains,
    StartsWith,
    EndsWith,
    NotContains,
    NotStartsWith,
    NotEndsWith,
}

impl FilterMatchMode {
    pub const ALL: [FilterMatchMode; 6] = [
        FilterMatchMode::Contains,
        FilterMatchMode::StartsWith,
        FilterMatchMode::EndsWith,
        FilterMatchMode::NotContains,
        FilterMatchMode::NotStartsWith,
        FilterMatchMode::NotEndsWith,
    ];

    pub fn label(self) -> &'static str {
        match self {
            FilterMatchMode::Contains => "包含",
            FilterMatchMode::StartsWith => "开头是",
            FilterMatchMode::EndsWith => "结尾是",
            FilterMatchMode::NotContains => "不包含",
            FilterMatchMode::NotStartsWith => "开头不是",
            FilterMatchMode::NotEndsWith => "结尾不是",
        }
    }

    pub fn matches(self, value: &str, needle: &str) -> bool {
        let value = value.to_lowercase();
        let needle = needle.to_lowercase();
        match self {
            FilterMatchMode::Contains => value.contains(&needle),
            FilterMatchMode::StartsWith => value.starts_with(&needle),
            FilterMatchMode::EndsWith => value.ends_with(&needle),
            FilterMatchMode::NotContains => !value.contains(&needle),
            FilterMatchMode::NotStartsWith => !value.starts_with(&needle),
            FilterMatchMode::NotEndsWith => !value.ends_with(&needle),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct FilterState {
    /// Lowercased selected values. Empty means no filter.
    pub values: HashSet<String>,
}

impl FilterState {
    pub fn active(&self) -> bool {
        !self.values.is_empty()
    }
}

pub struct EditSession {
    pub row: usize,
    pub col: usize,
    pub original: String,
    pub input: Entity<InputState>,
}

pub struct FilterPopup {
    pub col: ColKey,
    /// Position relative to the grid panel (left, top).
    pub x: f64,
    pub y: f64,
    pub values: Vec<String>,
    /// Lowercased checked values.
    pub checked: HashSet<String>,
    pub search: String,
    pub match_mode: FilterMatchMode,
    pub search_input: Entity<InputState>,
}

impl FilterPopup {
    pub fn visible_values(&self) -> Vec<&String> {
        let needle = self.search.trim();
        self.values
            .iter()
            .filter(|v| needle.is_empty() || self.match_mode.matches(v, needle))
            .collect()
    }

    pub fn sort_values(&mut self, ascending: bool) {
        self.values.sort_by_key(|v| v.to_lowercase());
        if !ascending {
            self.values.reverse();
        }
    }

    pub fn all_visible_checked(&self) -> Option<bool> {
        let visible = self.visible_values();
        if visible.is_empty() {
            return Some(false);
        }
        let checked = visible.iter().filter(|v| self.checked.contains(&v.to_lowercase())).count();
        if checked == visible.len() {
            Some(true)
        } else if checked == 0 {
            Some(false)
        } else {
            None
        }
    }
}

pub struct ComboPopup {
    pub row: usize,
    pub col: usize,
    /// Position relative to the grid body (left, top).
    pub x: f64,
    pub y: f64,
    pub selected: String,
}

pub struct ContextMenu {
    /// Position relative to the grid panel (left, top).
    pub x: f64,
    pub y: f64,
    pub view_row: usize,
    pub source: usize,
    pub col: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdjustOp {
    X,
    Y,
}

impl AdjustOp {
    pub fn title(self) -> &'static str {
        match self {
            AdjustOp::X => "批量修改选中行 X",
            AdjustOp::Y => "批量修改选中行 Y",
        }
    }
}

pub struct AdjustDialog {
    pub op: AdjustOp,
    pub input: Entity<InputState>,
    pub targets: Vec<String>,
    pub error: String,
}

pub struct DragSelect {
    pub append: bool,
    pub base: HashSet<(usize, usize)>,
    pub anchor: (usize, usize),
    pub start: (f64, f64),
    pub did_drag: bool,
    pub pending_edit: Option<(usize, usize)>,
}

pub struct ResizeState {
    pub col: usize,
    pub start_x: f64,
    pub start_width: f64,
}

pub struct ScrubState {
    pub row: usize,
    pub col: usize,
    pub start_x: f64,
    pub start_value: i32,
    pub before: CellVal,
    pub moved: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScrollbarDrag {
    Vertical { start_y: f64, start_offset: f64 },
    Horizontal { start_x: f64, start_offset: f64 },
}

pub struct GridState {
    pub columns: Vec<Column>,
    /// View row -> source row index in `Workspace::content.rows`.
    pub view: Vec<usize>,
    /// Row ids matching source row indices, used to keep selection stable.
    ids: Vec<String>,
    pub filters: HashMap<ColKey, FilterState>,
    pub show_errors_only: bool,
    pub show_highlighted_only: bool,
    pub search: String,
    search_by_source: HashMap<usize, Vec<usize>>,
    search_cells: HashSet<(usize, usize)>,
    search_rows: HashSet<usize>,
    search_order: Vec<(usize, usize)>,
    search_current: Option<usize>,
    pub selected: HashSet<(usize, usize)>,
    pub anchor: Option<(usize, usize)>,
    pub current: Option<(usize, usize)>,
    pub hover: Option<(usize, usize)>,
    pub hover_filter: Option<ColKey>,
    pub hover_resize: Option<ColKey>,
    pub scroll_x: f64,
    pub scroll_y: f64,
    pub viewport_w: f64,
    pub viewport_h: f64,
    pub layout: GridLayout,
    pub editing: Option<EditSession>,
    pub filter_popup: Option<FilterPopup>,
    pub combo_popup: Option<ComboPopup>,
    pub context_menu: Option<ContextMenu>,
    /// Header context menu anchor, body-local coordinates.
    pub header_menu: Option<(f64, f64)>,
    pub column_chooser: bool,
    pub adjust: Option<AdjustDialog>,
    /// AutoComplete suggestions for the annotation text editor.
    pub suggestions: Vec<SuggestionItem>,
    pub suggest_index: Option<usize>,
    pub suggest_scroll: usize,
    pub suggest_seq: u64,
    pub drag: Option<DragSelect>,
    pub resize: Option<ResizeState>,
    pub scrub: Option<ScrubState>,
    pub scrollbar_drag: Option<ScrollbarDrag>,
    pub flash: Option<(HashSet<(usize, usize)>, std::time::Instant)>,
}

impl Default for GridState {
    fn default() -> Self {
        Self::new()
    }
}

impl GridState {
    pub fn new() -> Self {
        let columns = default_columns();
        let layout = GridLayout::compute(&columns, 0.);
        Self {
            columns,
            view: Vec::new(),
            ids: Vec::new(),
            filters: HashMap::new(),
            show_errors_only: false,
            show_highlighted_only: false,
            search: String::new(),
            search_by_source: HashMap::new(),
            search_cells: HashSet::new(),
            search_rows: HashSet::new(),
            search_order: Vec::new(),
            search_current: None,
            selected: HashSet::new(),
            anchor: None,
            current: None,
            hover: None,
            hover_filter: None,
            hover_resize: None,
            scroll_x: 0.,
            scroll_y: 0.,
            viewport_w: 0.,
            viewport_h: 0.,
            layout,
            editing: None,
            filter_popup: None,
            combo_popup: None,
            context_menu: None,
            header_menu: None,
            column_chooser: false,
            adjust: None,
            suggestions: Vec::new(),
            suggest_index: None,
            suggest_scroll: 0,
            suggest_seq: 0,
            drag: None,
            resize: None,
            scrub: None,
            scrollbar_drag: None,
            flash: None,
        }
    }

    pub fn column_index(&self, key: ColKey) -> Option<usize> {
        self.columns.iter().position(|c| c.key == key)
    }

    pub fn column(&self, col: usize) -> Option<&Column> {
        self.columns.get(col)
    }

    pub fn set_viewport(&mut self, width: f64, height: f64) {
        let width = width.max(0.);
        let height = height.max(0.);
        if (self.viewport_w - width).abs() > 0.01 {
            self.viewport_w = width;
            self.layout = GridLayout::compute(&self.columns, width);
            self.scroll_x = self.scroll_x.clamp(0., self.layout.max_scroll_x());
        }
        self.viewport_h = height;
        self.clamp_scroll();
    }

    pub fn max_scroll_y(&self) -> f64 {
        (self.view.len() as f64 * ROW_HEIGHT - self.viewport_h).max(0.)
    }

    /// Drop the current AutoComplete list and invalidate in-flight queries.
    pub fn clear_suggestions(&mut self) {
        self.suggestions.clear();
        self.suggest_index = None;
        self.suggest_scroll = 0;
        self.suggest_seq += 1;
    }

    /// Recompute column geometry after a visibility or width change.
    pub fn relayout(&mut self) {
        self.layout = GridLayout::compute(&self.columns, self.viewport_w);
        self.clamp_scroll();
    }

    pub fn clamp_scroll(&mut self) {
        self.scroll_x = self.scroll_x.clamp(0., self.layout.max_scroll_x());
        self.scroll_y = self.scroll_y.clamp(0., self.max_scroll_y());
    }

    /// Recompute the filtered view, search highlights and selection mapping.
    pub fn refresh(&mut self, rows: &[Row]) {
        let key_of = |view: &[usize], ids: &[String], (r, c): (usize, usize)| -> Option<(String, usize)> {
            view.get(r).and_then(|&s| ids.get(s)).map(|id| (id.clone(), c))
        };
        let selected_ids: Vec<(String, usize)> = self.selected.iter().filter_map(|&p| key_of(&self.view, &self.ids, p)).collect();
        let anchor_id = self.anchor.and_then(|p| key_of(&self.view, &self.ids, p));
        let current_id = self.current.and_then(|p| key_of(&self.view, &self.ids, p));
        let hover_id = self.hover.and_then(|p| key_of(&self.view, &self.ids, p));

        self.rebuild_view(rows);

        let map = |view: &[usize], ids: &[String], (id, c): &(String, usize)| -> Option<(usize, usize)> {
            let src = ids.iter().position(|x| x == id)?;
            view.iter().position(|&s| s == src).map(|r| (r, *c))
        };
        let view = self.view.clone();
        let ids = self.ids.clone();
        self.selected = selected_ids.iter().filter_map(|k| map(&view, &ids, k)).collect();
        self.anchor = anchor_id.as_ref().and_then(|k| map(&view, &ids, k));
        self.current = current_id.as_ref().and_then(|k| map(&view, &ids, k));
        self.hover = hover_id.as_ref().and_then(|k| map(&view, &ids, k));
        self.clamp_scroll();
    }

    /// Rebuild the view without preserving selection (used after filter changes).
    pub fn refresh_reset(&mut self, rows: &[Row]) {
        self.rebuild_view(rows);
        self.clear_selection();
        self.hover = None;
        self.scroll_x = 0.;
        self.scroll_y = 0.;
        self.clamp_scroll();
    }

    fn rebuild_view(&mut self, rows: &[Row]) {
        self.ids = rows.iter().map(|r| r.annotation_unique_id.clone()).collect();
        let query = self.search.trim().to_lowercase();
        self.search_by_source.clear();
        if !query.is_empty() {
            for (i, row) in rows.iter().enumerate() {
                let mut cols = Vec::new();
                for (ci, column) in self.columns.iter().enumerate() {
                    if !column.visible || !column.key.searchable() {
                        continue;
                    }
                    let text = column.key.display(row).to_lowercase();
                    if !text.is_empty() && text.contains(&query) {
                        cols.push(ci);
                    }
                }
                if !cols.is_empty() {
                    self.search_by_source.insert(i, cols);
                }
            }
        }

        self.view = (0..rows.len())
            .filter(|&i| self.row_passes(rows, i, None))
            .collect();

        self.search_cells.clear();
        self.search_rows.clear();
        self.search_order.clear();
        for (view_row, &source) in self.view.iter().enumerate() {
            if let Some(cols) = self.search_by_source.get(&source) {
                self.search_rows.insert(view_row);
                for &col in cols {
                    self.search_cells.insert((view_row, col));
                    self.search_order.push((view_row, col));
                }
            }
        }
        if let Some(current) = self.search_current {
            if current >= self.search_order.len() {
                self.search_current = if self.search_order.is_empty() { None } else { Some(0) };
            }
        }
        self.layout = GridLayout::compute(&self.columns, self.viewport_w);
    }

    fn row_passes(&self, rows: &[Row], source: usize, skip: Option<ColKey>) -> bool {
        let Some(row) = rows.get(source) else {
            return false;
        };
        for (key, filter) in &self.filters {
            if Some(*key) == skip || !filter.active() {
                continue;
            }
            let value = key.display(row).to_lowercase();
            if !filter.values.contains(&value) {
                return false;
            }
        }
        if self.show_errors_only && row_error(row).is_none() {
            return false;
        }
        if self.show_highlighted_only && !row.is_highlighted {
            return false;
        }
        if !self.search.trim().is_empty() && !self.search_by_source.contains_key(&source) {
            return false;
        }
        true
    }

    pub fn row_count(&self) -> usize {
        self.view.len()
    }

    pub fn source_row(&self, view_row: usize) -> Option<usize> {
        self.view.get(view_row).copied()
    }

    pub fn view_row_of_source(&self, source: usize) -> Option<usize> {
        self.view.iter().position(|&s| s == source)
    }

    /// Rows intersecting the viewport body.
    pub fn visible_row_range(&self) -> std::ops::Range<usize> {
        if self.view.is_empty() || self.viewport_h <= 0. {
            return 0..0;
        }
        let first = (self.scroll_y / ROW_HEIGHT).floor().max(0.) as usize;
        let last = ((self.scroll_y + self.viewport_h) / ROW_HEIGHT).ceil() as usize;
        let end = last.min(self.view.len());
        first.min(end)..end
    }

    pub fn first_visible_column(&self) -> Option<usize> {
        self.columns.iter().position(|c| c.visible)
    }

    pub fn visible_columns(&self) -> Vec<usize> {
        self.layout.visible_columns(self.scroll_x)
    }

    pub fn has_active_filters(&self) -> bool {
        self.filters.values().any(FilterState::active)
            || self.show_errors_only
            || self.show_highlighted_only
            || !self.search.trim().is_empty()
    }

    // ---- Selection -------------------------------------------------------

    pub fn clear_selection(&mut self) {
        self.selected.clear();
        self.anchor = None;
        self.current = None;
    }

    pub fn is_selected(&self, row: usize, col: usize) -> bool {
        self.selected.contains(&(row, col))
    }

    pub fn select_cell(&mut self, row: usize, col: usize, append: bool) {
        if !append {
            self.selected.clear();
        }
        self.selected.insert((row, col));
        self.anchor = Some((row, col));
        self.current = Some((row, col));
    }

    pub fn select_range(
        &mut self,
        anchor: (usize, usize),
        target: (usize, usize),
        append: bool,
        base: Option<&HashSet<(usize, usize)>>,
    ) {
        let mut next = if append {
            base.cloned().unwrap_or_else(|| self.selected.clone())
        } else {
            HashSet::new()
        };
        let (r0, r1) = (anchor.0.min(target.0), anchor.0.max(target.0));
        let (c0, c1) = (anchor.1.min(target.1), anchor.1.max(target.1));
        for r in r0..=r1 {
            for c in c0..=c1 {
                next.insert((r, c));
            }
        }
        self.selected = next;
    }

    pub fn toggle_cell(&mut self, row: usize, col: usize) {
        if !self.selected.remove(&(row, col)) {
            self.selected.insert((row, col));
        }
    }

    /// Distinct source rows covered by the current cell selection, in view order.
    pub fn selected_source_rows(&self) -> Vec<usize> {
        let mut rows: Vec<usize> = self
            .selected
            .iter()
            .filter_map(|&(r, _)| self.view.get(r).copied())
            .collect();
        rows.sort_unstable();
        rows.dedup();
        rows
    }

    pub fn selected_bounds(&self) -> Option<(usize, usize, usize, usize)> {
        let mut iter = self.selected.iter();
        let &(r, c) = iter.next()?;
        let (mut min_r, mut max_r, mut min_c, mut max_c) = (r, r, c, c);
        for &(r, c) in iter {
            min_r = min_r.min(r);
            max_r = max_r.max(r);
            min_c = min_c.min(c);
            max_c = max_c.max(c);
        }
        Some((min_r, max_r, min_c, max_c))
    }

    /// Select the first cell of a source row (used when selection comes from
    /// the PDF preview).
    pub fn select_source_row(&mut self, source: usize) {
        if let Some(view_row) = self.view_row_of_source(source) {
            if let Some(col) = self.first_visible_column() {
                self.select_cell(view_row, col, false);
                self.ensure_cell_visible(view_row, col);
            }
        }
    }

    // ---- Geometry --------------------------------------------------------

    /// Body-local rect of a cell: (x, y, width, height).
    pub fn cell_rect(&self, row: usize, col: usize) -> Option<(f64, f64, f64, f64)> {
        let (x, width) = self.layout.column_rect(col, self.scroll_x);
        if width <= 0. {
            return None;
        }
        let y = row as f64 * ROW_HEIGHT - self.scroll_y;
        Some((x, y, width, ROW_HEIGHT))
    }

    pub fn hit_cell(&self, x: f64, y: f64, clamp: bool) -> Option<(usize, usize)> {
        if self.view.is_empty() || y < 0. || y >= self.viewport_h {
            return None;
        }
        let raw_row = ((y + self.scroll_y) / ROW_HEIGHT).floor();
        let row = if clamp {
            raw_row.max(0.).min((self.view.len() - 1) as f64) as usize
        } else {
            if raw_row < 0. || raw_row as usize >= self.view.len() {
                return None;
            }
            raw_row as usize
        };
        let col = self.layout.column_at(x, self.scroll_x, clamp)?;
        Some((row, col))
    }

    pub fn ensure_cell_visible(&mut self, row: usize, col: usize) {
        let top = row as f64 * ROW_HEIGHT;
        if top < self.scroll_y {
            self.scroll_y = top;
        } else if top + ROW_HEIGHT > self.scroll_y + self.viewport_h {
            self.scroll_y = top + ROW_HEIGHT - self.viewport_h;
        }
        if let Some(&region) = self.layout.regions.get(col) {
            if region == Region::Scrollable {
                let (x, w) = self.layout.column_rect(col, self.scroll_x);
                let band_left = self.layout.left_width;
                let band_right = self.viewport_w - self.layout.right_width;
                if x < band_left {
                    self.scroll_x = (self.scroll_x + x - band_left).max(0.);
                } else if x + w > band_right {
                    self.scroll_x = (self.scroll_x + x + w - band_right).max(0.);
                }
            }
        }
        self.clamp_scroll();
    }

    /// Move the active cell, skipping hidden columns and clamping to the view.
    pub fn step_visible_column(&self, from: usize, delta: i32) -> usize {
        if self.columns.is_empty() {
            return 0;
        }
        let mut col = from.min(self.columns.len() - 1);
        let step = delta.signum();
        let mut remaining = delta.abs();
        while remaining > 0 {
            let mut next = col as i32 + step;
            while next >= 0 && (next as usize) < self.columns.len() && !self.columns[next as usize].visible {
                next += step;
            }
            if next < 0 || next as usize >= self.columns.len() {
                break;
            }
            col = next as usize;
            remaining -= 1;
        }
        col
    }

    pub fn move_current(&mut self, dcol: i32, drow: i32) -> Option<(usize, usize)> {
        if self.view.is_empty() || self.columns.is_empty() {
            return None;
        }
        let (cur_row, cur_col) = self.current.unwrap_or((
            0,
            self.first_visible_column().unwrap_or(0),
        ));
        let new_row = (cur_row as i32 + drow).clamp(0, self.view.len() as i32 - 1) as usize;
        let new_col = self.step_visible_column(cur_col, dcol);
        self.select_cell(new_row, new_col, false);
        self.ensure_cell_visible(new_row, new_col);
        Some((new_row, new_col))
    }

    // ---- Filters ---------------------------------------------------------

    /// Unique filter values for a column given the other active filters.
    pub fn filter_values(&self, rows: &[Row], col: ColKey) -> Vec<String> {
        let mut seen = HashSet::new();
        let mut values = Vec::new();
        for (source, row) in rows.iter().enumerate() {
            if !self.row_passes(rows, source, Some(col)) {
                continue;
            }
            let value = col.display(row);
            let key = value.to_lowercase();
            if seen.insert(key) {
                values.push(value);
            }
        }
        values.sort_by_key(|v| v.to_lowercase());
        values
    }

    pub fn open_filter_popup(
        &mut self,
        rows: &[Row],
        col: usize,
        x: f64,
        y: f64,
        search_input: Entity<InputState>,
    ) {
        let Some(column) = self.columns.get(col) else {
            return;
        };
        if !column.filterable || matches!(column.kind, ColKind::Checkbox) {
            return;
        }
        let key = column.key;
        let values = self.filter_values(rows, key);
        let active = self.filters.get(&key).filter(|f| f.active());
        let checked: HashSet<String> = match active {
            Some(filter) => values
                .iter()
                .filter(|v| filter.values.contains(&v.to_lowercase()))
                .map(|v| v.to_lowercase())
                .collect(),
            None => values.iter().map(|v| v.to_lowercase()).collect(),
        };
        self.filter_popup = Some(FilterPopup {
            col: key,
            x,
            y,
            values,
            checked,
            search: String::new(),
            match_mode: FilterMatchMode::Contains,
            search_input,
        });
    }

    pub fn apply_filter_popup(&mut self, rows: &[Row]) {
        let Some(popup) = self.filter_popup.take() else {
            return;
        };
        let search = popup.search.trim();
        let visible: Vec<String> = popup.visible_values().into_iter().cloned().collect();
        let selected: HashSet<String> = visible
            .iter()
            .filter(|v| popup.checked.contains(&v.to_lowercase()))
            .map(|v| v.to_lowercase())
            .collect();
        if selected.is_empty() || (search.is_empty() && selected.len() == popup.values.len()) {
            self.filters.remove(&popup.col);
        } else {
            self.filters.insert(popup.col, FilterState { values: selected });
        }
        self.refresh_reset(rows);
    }

    pub fn clear_filter(&mut self, key: ColKey, rows: &[Row]) {
        self.filters.remove(&key);
        self.refresh_reset(rows);
    }

    pub fn clear_all_filters(&mut self, rows: &[Row]) {
        self.filters.clear();
        self.search.clear();
        self.search_current = None;
        self.show_errors_only = false;
        self.show_highlighted_only = false;
        self.refresh_reset(rows);
    }

    pub fn set_search(&mut self, rows: &[Row], query: String) {
        if self.search == query {
            return;
        }
        self.search = query;
        self.search_current = None;
        self.rebuild_view(rows);
        self.clear_selection();
        self.scroll_y = 0.;
        self.scroll_x = 0.;
        self.clamp_scroll();
    }

    pub fn search_match_rows(&self) -> usize {
        self.search_rows.len()
    }

    pub fn has_search(&self) -> bool {
        !self.search.trim().is_empty()
    }

    pub fn search_match_index(&self) -> Option<usize> {
        self.search_current
    }

    pub fn search_count(&self) -> (usize, usize) {
        let current = self
            .search_current
            .map(|i| i + 1)
            .unwrap_or(0);
        (current, self.search_order.len())
    }

    /// Advance the current search match. Returns the selected cell.
    pub fn move_search_match(&mut self, forward: bool) -> Option<(usize, usize)> {
        if self.search_order.is_empty() {
            return None;
        }
        let len = self.search_order.len();
        let next = match self.search_current {
            None => {
                if forward {
                    0
                } else {
                    len - 1
                }
            }
            Some(i) => {
                if forward {
                    (i + 1) % len
                } else {
                    (i + len - 1) % len
                }
            }
        };
        self.search_current = Some(next);
        let (row, col) = self.search_order[next];
        self.select_cell(row, col, false);
        self.ensure_cell_visible(row, col);
        Some((row, col))
    }

    pub fn search_cell_state(&self, row: usize, col: usize) -> Option<bool> {
        if !self.search_cells.contains(&(row, col)) {
            return None;
        }
        let current = self
            .search_current
            .and_then(|i| self.search_order.get(i))
            .copied()
            == Some((row, col));
        Some(current)
    }

    pub fn row_has_search_match(&self, row: usize) -> bool {
        self.search_rows.contains(&row)
    }

    pub fn toggle_errors_filter(&mut self, rows: &[Row]) {
        self.show_errors_only = !self.show_errors_only;
        self.refresh_reset(rows);
    }

    pub fn toggle_highlight_filter(&mut self, rows: &[Row]) {
        self.show_highlighted_only = !self.show_highlighted_only;
        self.refresh_reset(rows);
    }

    /// Status-bar text: `共 N 行` or `共 N 行（筛选自 M 行）`.
    pub fn status_text(&self, total: usize) -> String {
        let filtered = self.view.len();
        if filtered == total {
            format!("共 {total} 行")
        } else {
            format!("共 {filtered} 行（筛选自 {total} 行）")
        }
    }

    pub fn scroll_by(&mut self, dx: f64, dy: f64) {
        self.scroll_x += dx;
        self.scroll_y += dy;
        self.clamp_scroll();
    }
}

#[cfg(test)]
mod tests {
    use super::{cell_error, row_error, CellVal, ColKey, FilterState, GridState};
    use crate::model::Row;

    fn sample_rows() -> Vec<Row> {
        vec![
            Row {
                form_name: Some("DM".into()),
                page_num: 1,
                var_name: "BRTHDTC".into(),
                text: "Date of birth".into(),
                kind: "Variable".into(),
                annotation_text: "Birth date".into(),
                annotation_text_domain: "DM".into(),
                ..Row::default()
            },
            Row {
                form_name: Some("AE".into()),
                page_num: 2,
                var_name: "AETERM".into(),
                text: "Adverse term".into(),
                kind: "Variable".into(),
                annotation_text: "Reported term".into(),
                annotation_text_domain: "".into(),
                ..Row::default()
            },
            Row {
                form_name: Some("DM".into()),
                page_num: 1,
                var_name: "SEX".into(),
                text: "Sex".into(),
                kind: "Value".into(),
                annotation_text: "[NOT SUBMITTED]".into(),
                annotation_text_domain: "".into(),
                ..Row::default()
            },
        ]
    }

    #[test]
    fn cell_values_round_trip_and_validate() {
        let mut row = sample_rows().remove(0);
        assert_eq!(ColKey::Form.value(&row), CellVal::Text("DM".into()));
        ColKey::X.set_value(&mut row, &CellVal::Int(120)).unwrap();
        assert_eq!(row.x, 120);
        assert!(ColKey::Line.set_value(&mut row, &CellVal::Int(0)).is_err());
        assert!(ColKey::Width.set_value(&mut row, &CellVal::Int(-1)).is_err());
        ColKey::Dotted.set_value(&mut row, &CellVal::Bool(true)).unwrap();
        assert!(row.annotation_dotted);
        assert_eq!(ColKey::X.parse_number(" 42 ").unwrap(), CellVal::Int(42));
        assert!(ColKey::Line.parse_number("0").is_err());
        assert!(ColKey::CalloutShape.set_value(&mut row, &CellVal::Text("Bogus".into())).is_err());
        ColKey::CalloutShape.set_value(&mut row, &CellVal::Text("Rectangle".into())).unwrap();
        assert_eq!(row.callout.callout_shape, "Rectangle");
    }

    #[test]
    fn domain_validation_matches_annotation_rules() {
        let rows = sample_rows();
        assert!(row_error(&rows[0]).is_none());
        assert_eq!(row_error(&rows[1]), Some("注释文本不为空时，所属域不能为空"));
        assert!(row_error(&rows[2]).is_none(), "[NOT SUBMITTED] needs no domain");
        assert!(cell_error(&rows[1], ColKey::Domain).is_some());
        assert!(cell_error(&rows[1], ColKey::Annotation).is_none());
    }

    #[test]
    fn filters_error_filter_and_search_narrow_the_view() {
        let rows = sample_rows();
        let mut grid = GridState::new();
        grid.set_viewport(1400., 300.);
        grid.refresh(&rows);
        assert_eq!(grid.view, vec![0, 1, 2]);

        grid.toggle_errors_filter(&rows);
        assert_eq!(grid.view, vec![1]);
        grid.toggle_errors_filter(&rows);
        assert_eq!(grid.view.len(), 3);

        grid.set_search(&rows, "birth".into());
        assert_eq!(grid.view, vec![0]);
        assert_eq!(grid.search_match_rows(), 1);
        assert_eq!(grid.search_cell_state(0, ColKey::Text.index()), Some(false));
        assert_eq!(grid.search_cell_state(0, ColKey::Annotation.index()), Some(false));
        assert_eq!(grid.move_search_match(true), Some((0, ColKey::Text.index())));
        assert_eq!(grid.search_cell_state(0, ColKey::Text.index()), Some(true));
        assert_eq!(grid.search_cell_state(0, ColKey::Annotation.index()), Some(false));

        grid.set_search(&rows, "".into());
        let mut filter = FilterState::default();
        filter.values.insert("dm".into());
        grid.filters.insert(ColKey::Form, filter);
        grid.refresh(&rows);
        assert_eq!(grid.view, vec![0, 2]);
    }

    #[test]
    fn cell_selection_range_and_navigation_skip_hidden_columns() {
        let rows = sample_rows();
        let mut grid = GridState::new();
        grid.set_viewport(1400., 300.);
        grid.refresh(&rows);

        grid.select_cell(0, 1, false);
        grid.select_range((0, 1), (1, 3), false, None);
        assert_eq!(grid.selected.len(), 6);
        assert_eq!(grid.selected_source_rows(), vec![0, 1]);

        grid.clear_selection();
        grid.current = Some((0, ColKey::Kind.index()));
        grid.columns[ColKey::Page.index()].visible = false;
        let (r, c) = grid.move_current(1, 0).unwrap();
        assert_eq!((r, c), (0, ColKey::Var.index()));
        let (r, c) = grid.move_current(-1, 0).unwrap();
        assert_eq!((r, c), (0, ColKey::Kind.index()));
        let (r, c) = grid.move_current(-1, 0).unwrap();
        assert_eq!((r, c), (0, ColKey::Form.index()));
        let (r, _) = grid.move_current(0, 5).unwrap();
        assert_eq!(r, 2);
    }

    #[test]
    fn selection_is_remapped_when_rows_change() {
        let mut rows = sample_rows();
        let mut grid = GridState::new();
        grid.set_viewport(1400., 300.);
        grid.refresh(&rows);
        grid.select_cell(1, 2, false);

        // Insert a row before the selected one; selection should follow the source row.
        rows.insert(0, Row { var_name: "NEW".into(), ..Row::default() });
        grid.refresh(&rows);
        assert_eq!(grid.selected_source_rows(), vec![2]);
        assert_eq!(grid.current, Some((2, 2)));
    }

    #[test]
    fn filter_popup_applies_checked_values_and_clear_resets() {
        let rows = sample_rows();
        let mut grid = GridState::new();
        grid.set_viewport(1400., 300.);
        grid.refresh(&rows);
        // Drive the popup logic without an InputState entity by exercising state directly.
        let mut popup_values = grid.filter_values(&rows, ColKey::Form);
        popup_values.sort();
        assert_eq!(popup_values, vec!["AE".to_string(), "DM".to_string()]);
        let mut filter = FilterState::default();
        filter.values.insert("dm".into());
        grid.filters.insert(ColKey::Form, filter);
        grid.refresh_reset(&rows);
        assert_eq!(grid.view, vec![0, 2]);
        grid.clear_all_filters(&rows);
        assert_eq!(grid.view.len(), 3);
    }
}
