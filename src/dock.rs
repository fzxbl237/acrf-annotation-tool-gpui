//! Two-pane dock modeled on the Avalonia `Controls/Dock/Dock.cs` control.
//!
//! Holds the persisted layout state (layout mode, dock side, split ratios,
//! pane visibility and floating bounds), the geometry helpers used by the
//! renderer and the `settings.json` persistence compatible with the Avalonia
//! application (`PanelDock` / `PdfDock` entries).

use gpui_kit::*;
use serde_json::{Map, Value, json};
use std::{fs, path::PathBuf};

pub const SPLITTER: f64 = 8.0;
pub const HEADER_HEIGHT: f64 = 44.0;
pub const MIN_HORIZONTAL: f64 = 240.0;
pub const MIN_VERTICAL: f64 = 160.0;
pub const FLOATING_MIN_WIDTH: f64 = 280.0;
pub const FLOATING_MIN_HEIGHT: f64 = 240.0;
pub const FLOATING_DEFAULT_WIDTH: f64 = 340.0;
pub const FLOATING_DEFAULT_HEIGHT: f64 = 360.0;
pub const INDICATOR_SIZE: f64 = 48.0;
pub const INDICATOR_MARGIN: f64 = 10.0;
pub const RATIO_MIN: f64 = 0.05;
pub const RATIO_MAX: f64 = 0.95;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DockSide {
    Left,
    Right,
    Top,
    Bottom,
}

impl DockSide {
    pub const ALL: [DockSide; 4] = [Self::Left, Self::Right, Self::Top, Self::Bottom];

    pub fn horizontal(self) -> bool {
        matches!(self, Self::Left | Self::Right)
    }

    pub fn layout(self) -> DockLayout {
        if self.horizontal() { DockLayout::LeftRight } else { DockLayout::TopBottom }
    }

    /// Side of the hosting dock's pane when a nested dock is dropped on `side`.
    pub fn swap_for_host(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
            Self::Top => Self::Bottom,
            Self::Bottom => Self::Top,
        }
    }

    fn code(self) -> u8 {
        match self {
            Self::Left => 0,
            Self::Right => 1,
            Self::Top => 2,
            Self::Bottom => 3,
        }
    }

    fn from_code(v: u64) -> Option<Self> {
        match v {
            0 => Some(Self::Left),
            1 => Some(Self::Right),
            2 => Some(Self::Top),
            3 => Some(Self::Bottom),
            _ => None,
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        match name {
            "Left" => Some(Self::Left),
            "Right" => Some(Self::Right),
            "Top" => Some(Self::Top),
            "Bottom" => Some(Self::Bottom),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DockLayout {
    LeftRight,
    TopBottom,
    Floating,
}

impl DockLayout {
    fn code(self) -> u8 {
        match self {
            Self::LeftRight => 0,
            Self::TopBottom => 1,
            Self::Floating => 2,
        }
    }

    fn from_code(v: u64) -> Option<Self> {
        match v {
            0 => Some(Self::LeftRight),
            1 => Some(Self::TopBottom),
            2 => Some(Self::Floating),
            _ => None,
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        match name {
            "LeftRight" => Some(Self::LeftRight),
            "TopBottom" => Some(Self::TopBottom),
            "Floating" => Some(Self::Floating),
            _ => None,
        }
    }
}

/// Persisted state of a single dock, mirroring Avalonia's `DockLayoutState`.
#[derive(Clone, Debug, PartialEq)]
pub struct DockState {
    pub layout: DockLayout,
    pub last_docked: DockLayout,
    pub side: DockSide,
    /// Share of the main content in the horizontal layout (0.05..=0.95).
    pub horizontal_ratio: f64,
    /// Share of the main content in the vertical layout (0.05..=0.95).
    pub vertical_ratio: f64,
    pub pane_open: bool,
    pub floating_x: Option<i32>,
    pub floating_y: Option<i32>,
    pub floating_width: f64,
    pub floating_height: f64,
    pub floating_maximized: bool,
}

impl Default for DockState {
    fn default() -> Self {
        Self {
            layout: DockLayout::LeftRight,
            last_docked: DockLayout::LeftRight,
            side: DockSide::Right,
            horizontal_ratio: 0.5,
            vertical_ratio: 0.5,
            pane_open: true,
            floating_x: None,
            floating_y: None,
            floating_width: FLOATING_DEFAULT_WIDTH,
            floating_height: FLOATING_DEFAULT_HEIGHT,
            floating_maximized: false,
        }
    }
}

impl DockState {
    /// Mirrors Avalonia's `OnPropertyChanged(LayoutProperty)`.
    pub fn set_layout(&mut self, layout: DockLayout) {
        if self.layout == layout {
            return;
        }
        if layout != DockLayout::Floating {
            self.last_docked = layout;
            if layout == DockLayout::LeftRight && !self.side.horizontal() {
                self.side = DockSide::Right;
            }
            if layout == DockLayout::TopBottom && self.side.horizontal() {
                self.side = DockSide::Bottom;
            }
        }
        self.layout = layout;
    }

    pub fn dock_to(&mut self, side: DockSide) {
        self.side = side;
        let layout = side.layout();
        self.set_layout(layout);
    }

    pub fn restore_docked(&mut self) {
        self.set_layout(self.last_docked);
    }

    pub fn toggle_floating(&mut self) {
        if self.layout == DockLayout::Floating {
            self.restore_docked();
        } else {
            self.set_layout(DockLayout::Floating);
        }
    }

    pub fn to_value(&self) -> Value {
        let mut map = Map::new();
        map.insert("Layout".into(), json!(self.layout.code()));
        map.insert("LastDocked".into(), json!(self.last_docked.code()));
        map.insert("Side".into(), json!(self.side.code()));
        map.insert("HorizontalRatio".into(), json!(self.horizontal_ratio));
        map.insert("VerticalRatio".into(), json!(self.vertical_ratio));
        map.insert("IsPaneOpen".into(), json!(self.pane_open));
        map.insert("FloatingX".into(), self.floating_x.map_or(Value::Null, |v| json!(v)));
        map.insert("FloatingY".into(), self.floating_y.map_or(Value::Null, |v| json!(v)));
        map.insert("FloatingWidth".into(), json!(self.floating_width));
        map.insert("FloatingHeight".into(), json!(self.floating_height));
        map.insert("FloatingMaximized".into(), json!(self.floating_maximized));
        Value::Object(map)
    }

    /// Mirrors Avalonia's `RestoreLayoutState` validation; returns `None` when
    /// the stored state is invalid and must be ignored.
    pub fn from_value(value: &Value) -> Option<Self> {
        let object = value.as_object()?;
        let layout = enum_field(object, "Layout", DockLayout::from_code, DockLayout::from_name)?;
        let last_docked = enum_field(object, "LastDocked", DockLayout::from_code, DockLayout::from_name)?;
        let side = enum_field(object, "Side", DockSide::from_code, DockSide::from_name)?;
        if last_docked == DockLayout::Floating {
            return None;
        }
        let ratio = |key: &str| {
            object
                .get(key)
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite())
                .map(|v| v.clamp(RATIO_MIN, RATIO_MAX))
                .unwrap_or(0.5)
        };
        let size = |key: &str, default: f64| {
            object
                .get(key)
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite())
                .unwrap_or(default)
        };
        let coord = |key: &str| object.get(key).and_then(Value::as_f64).filter(|v| v.is_finite()).map(|v| v as i32);
        Some(Self {
            layout,
            last_docked,
            side,
            horizontal_ratio: ratio("HorizontalRatio"),
            vertical_ratio: ratio("VerticalRatio"),
            pane_open: object.get("IsPaneOpen").and_then(Value::as_bool).unwrap_or(true),
            floating_x: coord("FloatingX"),
            floating_y: coord("FloatingY"),
            floating_width: size("FloatingWidth", FLOATING_DEFAULT_WIDTH),
            floating_height: size("FloatingHeight", FLOATING_DEFAULT_HEIGHT),
            floating_maximized: object.get("FloatingMaximized").and_then(Value::as_bool).unwrap_or(false),
        })
    }
}

fn enum_field<T: Copy>(
    object: &Map<String, Value>,
    key: &str,
    from_code: fn(u64) -> Option<T>,
    from_name: fn(&str) -> Option<T>,
) -> Option<T> {
    match object.get(key)? {
        Value::Number(n) => from_code(n.as_u64()?),
        Value::String(s) => from_name(s),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && x <= self.x + self.w && y >= self.y && y <= self.y + self.h
    }
}

/// Pixel rects of a dock inside its area (coordinates relative to the dock area).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DockRects {
    pub main: Rect,
    pub splitter: Option<Rect>,
    pub pane: Option<Rect>,
    pub horizontal: bool,
    /// Total space available for the two columns/rows (area size minus the splitter).
    pub usable: f64,
    /// Width (horizontal) or height (vertical) of the visually first column/row.
    pub first: f64,
    pub min: f64,
    pub pane_first: bool,
}

/// Avalonia's `Dock.BuildLayout` geometry: star sized columns/rows with a fixed
/// 8 px splitter and 240/160 px minimums for both panes.
pub fn layout_rects(area: Rect, state: &DockState, override_first: Option<f64>) -> DockRects {
    let horizontal = state.layout == DockLayout::LeftRight;
    let total = if horizontal { area.w } else { area.h };
    if state.layout == DockLayout::Floating || !state.pane_open || total <= SPLITTER {
        return DockRects {
            main: area,
            splitter: None,
            pane: None,
            horizontal,
            usable: (total - SPLITTER).max(0.),
            first: total.max(0.),
            min: 0.,
            pane_first: false,
        };
    }
    let usable = (total - SPLITTER).max(0.);
    let min = if horizontal { MIN_HORIZONTAL } else { MIN_VERTICAL };
    let ratio = if horizontal { state.horizontal_ratio } else { state.vertical_ratio };
    let pane_first = matches!(state.side, DockSide::Left | DockSide::Top);
    let first = match override_first {
        Some(value) => value.clamp(0., usable),
        None => {
            let raw = (if pane_first { 1. - ratio } else { ratio }) * usable;
            let lo = min.min(usable / 2.);
            raw.clamp(lo, (usable - lo).max(lo))
        }
    };
    let second = (usable - first).max(0.);
    let (first_rect, second_rect) = if horizontal {
        (
            Rect::new(area.x, area.y, first, area.h),
            Rect::new(area.x + first + SPLITTER, area.y, second, area.h),
        )
    } else {
        (
            Rect::new(area.x, area.y, area.w, first),
            Rect::new(area.x, area.y + first + SPLITTER, area.w, second),
        )
    };
    let splitter = if horizontal {
        Rect::new(area.x + first, area.y, SPLITTER, area.h)
    } else {
        Rect::new(area.x, area.y + first, area.w, SPLITTER)
    };
    let (main, pane) = if pane_first { (second_rect, first_rect) } else { (first_rect, second_rect) };
    DockRects { main, splitter: Some(splitter), pane: Some(pane), horizontal, usable, first, min, pane_first }
}

/// Same 44 px asymptote and 0.55 resistance as Avalonia's `Rubber`.
pub fn rubber(distance: f64) -> f64 {
    let distance = distance.max(0.);
    distance * 44. * 0.55 / (44. + 0.55 * distance)
}

/// First-column size while dragging the splitter (`raw` is the unclamped size).
pub fn drag_size(raw: f64, total: f64, min: f64) -> f64 {
    let lo = min.min(total / 2.);
    let hi = total - lo;
    if raw < lo {
        lo - rubber(lo - raw)
    } else if raw > hi {
        hi + rubber(raw - hi)
    } else {
        raw
    }
}

/// Ratio stored after releasing the splitter: main content size / total. The
/// rubber-banded overshoot snaps back to the minimum pane size on release.
pub fn ratio_from_drag(current: f64, total: f64, min: f64, side: DockSide) -> f64 {
    if total <= 0. {
        return 0.5;
    }
    let lo = min.min(total / 2.);
    let target = current.clamp(lo, total - lo);
    let main_size = if matches!(side, DockSide::Left | DockSide::Top) { total - target } else { target };
    (main_size / total).clamp(RATIO_MIN, RATIO_MAX)
}

/// Target rect (relative to `area`) of an edge indicator.
pub fn indicator_rect(area: Rect, side: DockSide) -> Rect {
    let size = INDICATOR_SIZE;
    let margin = INDICATOR_MARGIN;
    let (x, y) = match side {
        DockSide::Left => (area.x + margin, area.y + (area.h - size) / 2.),
        DockSide::Right => (area.x + area.w - size - margin, area.y + (area.h - size) / 2.),
        DockSide::Top => (area.x + (area.w - size) / 2., area.y + margin),
        DockSide::Bottom => (area.x + (area.w - size) / 2., area.y + area.h - size - margin),
    };
    Rect::new(x, y, size, size)
}

/// Preview rect shown on the host dock while dragging a pane over `side`.
pub fn preview_rect(area: Rect, host: &DockState, side: DockSide) -> Rect {
    match side {
        DockSide::Left => {
            let w = area.w * (1. - host.horizontal_ratio);
            Rect::new(area.x, area.y, w, area.h)
        }
        DockSide::Right => {
            let w = area.w * (1. - host.horizontal_ratio);
            Rect::new(area.x + area.w - w, area.y, w, area.h)
        }
        DockSide::Top => {
            let h = area.h * (1. - host.vertical_ratio);
            Rect::new(area.x, area.y, area.w, h)
        }
        DockSide::Bottom => {
            let h = area.h * (1. - host.vertical_ratio);
            Rect::new(area.x, area.y + area.h - h, area.w, h)
        }
    }
}

/// Avalonia checks that `(x + 80, y + 20)` lies on a working area before
/// restoring a floating window position.
pub fn floating_visible(displays: &[Rect], x: i32, y: i32) -> bool {
    let point_x = f64::from(x) + 80.;
    let point_y = f64::from(y) + 20.;
    displays.iter().any(|display| display.contains(point_x, point_y))
}

pub fn settings_path() -> Option<PathBuf> {
    let appdata = std::env::var_os("APPDATA")?;
    Some(PathBuf::from(appdata).join("AcrfAnnotationTool").join("settings.json"))
}

pub fn parse_settings(json: &str) -> (Option<DockState>, Option<DockState>) {
    let Ok(value) = serde_json::from_str::<Value>(json) else {
        return (None, None);
    };
    let Some(object) = value.as_object() else {
        return (None, None);
    };
    let panel = object.get("PanelDock").and_then(DockState::from_value);
    let pdf = object.get("PdfDock").and_then(DockState::from_value);
    (panel, pdf)
}

/// Merge `PanelDock` / `PdfDock` into an existing `settings.json` document,
/// keeping every unrelated key written by the Avalonia application.
pub fn merge_settings(existing: Option<&str>, panel: &DockState, pdf: &DockState) -> String {
    let mut root = existing
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .and_then(|value| match value {
            Value::Object(map) => Some(map),
            _ => None,
        })
        .unwrap_or_default();
    root.insert("PanelDock".into(), panel.to_value());
    root.insert("PdfDock".into(), pdf.to_value());
    serde_json::to_string_pretty(&Value::Object(root)).unwrap_or_else(|_| "{}".into())
}

pub fn load_saved() -> (Option<DockState>, Option<DockState>) {
    let Some(path) = settings_path() else {
        return (None, None);
    };
    match fs::read_to_string(path) {
        Ok(text) => parse_settings(&text),
        Err(_) => (None, None),
    }
}

pub fn save_saved(panel: &DockState, pdf: &DockState) -> Result<(), String> {
    let Some(path) = settings_path() else {
        return Err("无法定位设置目录。".into());
    };
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let existing = fs::read_to_string(&path).ok();
    let text = merge_settings(existing.as_deref(), panel, pdf);
    fs::write(&path, text).map_err(|e| e.to_string())
}

pub const DEFAULT_DOMAIN_OFFSET: i32 = 8;
pub const MAX_DOMAIN_OFFSET: i32 = 1000;

/// Reads `[horizontal, vertical]` Domain annotation offsets (DIPs at 100% zoom)
/// from `settings.json`, falling back to the default 8px when missing or invalid.
pub fn parse_domain_offsets(json: &str) -> [i32; 2] {
    let value = serde_json::from_str::<Value>(json).ok();
    let read = |key: &str| {
        let number = value.as_ref()?.get(key)?.as_f64()?;
        number
            .is_finite()
            .then(|| number.round().clamp(0., f64::from(MAX_DOMAIN_OFFSET)) as i32)
    };
    [
        read("DomainAnnotationHorizontalOffset").unwrap_or(DEFAULT_DOMAIN_OFFSET),
        read("DomainAnnotationVerticalOffset").unwrap_or(DEFAULT_DOMAIN_OFFSET),
    ]
}

/// Merge the Domain offsets into an existing `settings.json` document, keeping
/// every unrelated key written by the Avalonia application.
pub fn merge_domain_offsets(existing: Option<&str>, offsets: [i32; 2]) -> String {
    let mut root = existing
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .and_then(|value| match value {
            Value::Object(map) => Some(map),
            _ => None,
        })
        .unwrap_or_default();
    root.insert("DomainAnnotationHorizontalOffset".into(), Value::from(offsets[0].clamp(0, MAX_DOMAIN_OFFSET)));
    root.insert("DomainAnnotationVerticalOffset".into(), Value::from(offsets[1].clamp(0, MAX_DOMAIN_OFFSET)));
    serde_json::to_string_pretty(&Value::Object(root)).unwrap_or_else(|_| "{}".into())
}

pub fn load_domain_offsets() -> [i32; 2] {
    settings_path()
        .and_then(|path| fs::read_to_string(path).ok())
        .map_or([DEFAULT_DOMAIN_OFFSET; 2], |text| parse_domain_offsets(&text))
}

pub fn save_domain_offsets(offsets: [i32; 2]) -> Result<(), String> {
    let Some(path) = settings_path() else {
        return Err("无法定位设置目录。".into());
    };
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let existing = fs::read_to_string(&path).ok();
    let text = merge_domain_offsets(existing.as_deref(), offsets);
    fs::write(&path, text).map_err(|e| e.to_string())
}

pub fn parse_project_data_dir(json: &str) -> Option<PathBuf> {
    let value = serde_json::from_str::<Value>(json).ok()?;
    let raw = value.get("ProjectDataDirectory")?.as_str()?.trim();
    (!raw.is_empty()).then(|| PathBuf::from(raw))
}

pub fn merge_project_data_dir(existing: Option<&str>, dir: Option<&std::path::Path>) -> String {
    let mut root = existing
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .and_then(|value| match value {
            Value::Object(map) => Some(map),
            _ => None,
        })
        .unwrap_or_default();
    match dir {
        Some(path) => {
            let trimmed = path.to_string_lossy().trim().to_owned();
            if trimmed.is_empty() {
                root.remove("ProjectDataDirectory");
            } else {
                root.insert("ProjectDataDirectory".into(), Value::String(trimmed));
            }
        }
        None => {
            root.remove("ProjectDataDirectory");
        }
    }
    serde_json::to_string_pretty(&Value::Object(root)).unwrap_or_else(|_| "{}".into())
}

pub fn load_project_data_dir() -> Option<PathBuf> {
    settings_path()
        .and_then(|path| fs::read_to_string(path).ok())
        .and_then(|text| parse_project_data_dir(&text))
}

pub fn save_project_data_dir(dir: Option<&std::path::Path>) -> Result<(), String> {
    let Some(path) = settings_path() else {
        return Err("无法定位设置目录。".into());
    };
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let existing = fs::read_to_string(&path).ok();
    let text = merge_project_data_dir(existing.as_deref(), dir);
    fs::write(&path, text).map_err(|e| e.to_string())
}

/// Display bounds of every connected monitor in logical pixels.
pub fn display_rects(cx: &App) -> Vec<Rect> {
    cx.displays()
        .into_iter()
        .map(|display| {
            let bounds = display.visible_bounds();
            Rect::new(
                f64::from(f32::from(bounds.origin.x)),
                f64::from(f32::from(bounds.origin.y)),
                f64::from(f32::from(bounds.size.width)),
                f64::from(f32::from(bounds.size.height)),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    // `super::*` would pull in `gpui::test` and shadow the built-in `#[test]` attribute.
    use super::{
        DockLayout, DockSide, DockState, FLOATING_DEFAULT_WIDTH, INDICATOR_MARGIN,
        MAX_DOMAIN_OFFSET, RATIO_MAX, RATIO_MIN, Rect, SPLITTER, drag_size, floating_visible,
        indicator_rect, layout_rects, merge_domain_offsets, merge_project_data_dir,
        merge_settings, parse_domain_offsets, parse_project_data_dir, parse_settings,
        preview_rect, ratio_from_drag, rubber,
    };
    use serde_json::{Value, json};
    use std::path::{Path, PathBuf};

    fn area() -> Rect {
        Rect::new(4., 4., 1000., 600.)
    }

    #[test]
    fn layout_rects_splits_main_and_pane_with_splitter() {
        let state = DockState::default();
        let rects = layout_rects(area(), &state, None);
        assert!(rects.horizontal);
        assert!(!rects.pane_first);
        assert_eq!(rects.main, Rect::new(4., 4., 496., 600.));
        assert_eq!(rects.splitter, Some(Rect::new(500., 4., 8., 600.)));
        assert_eq!(rects.pane, Some(Rect::new(508., 4., 496., 600.)));
        assert_eq!(rects.main.w + rects.pane.unwrap().w + SPLITTER, 1000.);
    }

    #[test]
    fn layout_rects_respects_side_and_minimums() {
        let mut state = DockState::default();
        state.side = DockSide::Left;
        state.horizontal_ratio = 0.7;
        let rects = layout_rects(area(), &state, None);
        assert!(rects.pane_first);
        assert!((rects.pane.unwrap().w - 992. * 0.3).abs() < 1e-9);
        assert!((rects.main.w - 992. * 0.7).abs() < 1e-9);

        // Ratio below the minimum clamps the pane to 240 px and gives the rest to main.
        state.horizontal_ratio = 0.05;
        let rects = layout_rects(area(), &state, None);
        assert_eq!(rects.main.w, 240.);
        assert_eq!(rects.pane.unwrap().w, 992. - 240.);

        state.side = DockSide::Bottom;
        state.set_layout(DockLayout::TopBottom);
        state.vertical_ratio = 0.95;
        let rects = layout_rects(area(), &state, None);
        assert!(!rects.horizontal);
        assert_eq!(rects.main.h, 600. - SPLITTER - 160.);
        assert_eq!(rects.pane.unwrap().h, 160.);
    }

    #[test]
    fn layout_rects_hides_pane_when_closed_or_floating() {
        let mut state = DockState::default();
        state.pane_open = false;
        let rects = layout_rects(area(), &state, None);
        assert_eq!(rects.main, area());
        assert!(rects.splitter.is_none() && rects.pane.is_none());

        state.pane_open = true;
        state.layout = DockLayout::Floating;
        let rects = layout_rects(area(), &state, None);
        assert_eq!(rects.main, area());
        assert!(rects.splitter.is_none() && rects.pane.is_none());
    }

    #[test]
    fn splitter_drag_uses_rubber_band_and_clamps_on_release() {
        let total = 992.;
        assert_eq!(drag_size(500., total, 240.), 500.);
        assert!((drag_size(100., total, 240.) - (240. - rubber(140.))).abs() < 1e-9);
        assert!((rubber(140.) - 28.).abs() < 1e-9);
        assert!(drag_size(100., total, 240.) > 211.9);
        let ratio = ratio_from_drag(100., total, 240., DockSide::Right);
        assert!((ratio - 240. / total).abs() < 1e-9);
        let ratio = ratio_from_drag(100., total, 240., DockSide::Left);
        assert!((ratio - (total - 240.) / total).abs() < 1e-9);
        assert_eq!(ratio_from_drag(0., 0., 240., DockSide::Right), 0.5);
    }

    #[test]
    fn dock_state_transitions_mirror_avalonia() {
        let mut state = DockState::default();
        state.dock_to(DockSide::Top);
        assert_eq!(state.layout, DockLayout::TopBottom);
        assert_eq!(state.side, DockSide::Top);
        assert_eq!(state.last_docked, DockLayout::TopBottom);

        state.set_layout(DockLayout::LeftRight);
        assert_eq!(state.side, DockSide::Right, "vertical side resets to Right for LeftRight");
        assert_eq!(state.last_docked, DockLayout::LeftRight);

        state.toggle_floating();
        assert_eq!(state.layout, DockLayout::Floating);
        assert_eq!(state.last_docked, DockLayout::LeftRight);
        state.toggle_floating();
        assert_eq!(state.layout, DockLayout::LeftRight);

        state.set_layout(DockLayout::TopBottom);
        assert_eq!(state.side, DockSide::Bottom, "horizontal side resets to Bottom for TopBottom");
    }

    #[test]
    fn indicators_and_preview_geometry() {
        let rect = indicator_rect(area(), DockSide::Left);
        assert_eq!(rect, Rect::new(14., 280., 48., 48.));
        assert!(rect.contains(20., 300.));
        assert!(!rect.contains(70., 300.));

        let right = indicator_rect(area(), DockSide::Right);
        assert_eq!(right.x + right.w, area().x + area().w - INDICATOR_MARGIN);

        let mut host = DockState::default();
        host.horizontal_ratio = 0.6;
        host.vertical_ratio = 0.25;
        let preview = preview_rect(area(), &host, DockSide::Right);
        assert!((preview.w - 400.).abs() < 1e-9);
        assert_eq!(preview.x, 604.);
        let preview = preview_rect(area(), &host, DockSide::Bottom);
        assert!((preview.h - 450.).abs() < 1e-9);
        assert_eq!(preview.y, 154.);
    }

    #[test]
    fn floating_visibility_checks_offset_point() {
        let displays = [Rect::new(0., 0., 1920., 1080.)];
        assert!(floating_visible(&displays, 0, 0));
        assert!(floating_visible(&displays, 1800, 1040));
        assert!(!floating_visible(&displays, 1900, 0));
        assert!(!floating_visible(&displays, -200, 0));
    }

    #[test]
    fn settings_roundtrip_and_merge_keep_other_keys() {
        let mut panel = DockState::default();
        panel.horizontal_ratio = 0.5168;
        panel.floating_x = Some(120);
        panel.floating_y = Some(-40);
        let mut pdf = DockState::default();
        pdf.layout = DockLayout::Floating;
        pdf.last_docked = DockLayout::LeftRight;
        pdf.floating_width = 930.5;
        pdf.floating_height = 620.5;
        pdf.floating_maximized = true;

        let existing = r#"{"Language": false, "PanelDock": null, "DomainColorGroupingMode": 1}"#;
        let merged = merge_settings(Some(existing), &panel, &pdf);
        let value: Value = serde_json::from_str(&merged).unwrap();
        assert_eq!(value["Language"], json!(false));
        assert_eq!(value["DomainColorGroupingMode"], json!(1));
        assert_eq!(value["PanelDock"]["Layout"], json!(0));
        assert_eq!(value["PanelDock"]["Side"], json!(1));
        assert_eq!(value["PdfDock"]["Layout"], json!(2));

        let (restored_panel, restored_pdf) = parse_settings(&merged);
        assert_eq!(restored_panel.unwrap(), panel);
        assert_eq!(restored_pdf.unwrap(), pdf);
    }

    #[test]
    fn invalid_or_out_of_range_settings_are_sanitized() {
        let json = r#"{
            "PanelDock": {"Layout": 0, "LastDocked": 2, "Side": 1},
            "PdfDock": {"Layout": 1, "LastDocked": 1, "Side": 2, "HorizontalRatio": 9.0,
                        "VerticalRatio": -3.0, "FloatingWidth": null}
        }"#;
        let (panel, pdf) = parse_settings(json);
        assert!(panel.is_none(), "LastDocked == Floating is rejected");
        let pdf = pdf.unwrap();
        assert_eq!(pdf.layout, DockLayout::TopBottom);
        assert_eq!(pdf.side, DockSide::Top);
        assert_eq!(pdf.horizontal_ratio, RATIO_MAX);
        assert_eq!(pdf.vertical_ratio, RATIO_MIN);
        assert_eq!(pdf.floating_width, FLOATING_DEFAULT_WIDTH);
        assert!(pdf.pane_open);
        assert_eq!(parse_settings("not json").0, None);
        assert_eq!(parse_settings(r#"{"PdfDock": {"Layout": 7, "LastDocked": 0, "Side": 0}}"#).1, None);
    }

    #[test]
    fn domain_offsets_parse_sanitize_and_merge() {
        assert_eq!(parse_domain_offsets("not json"), [8, 8]);
        assert_eq!(parse_domain_offsets(r#"{"Language": false}"#), [8, 8]);
        assert_eq!(
            parse_domain_offsets(r#"{"DomainAnnotationHorizontalOffset": 48, "DomainAnnotationVerticalOffset": 75}"#),
            [48, 75]
        );
        assert_eq!(
            parse_domain_offsets(r#"{"DomainAnnotationHorizontalOffset": -12.4, "DomainAnnotationVerticalOffset": 5000}"#),
            [0, MAX_DOMAIN_OFFSET]
        );
        assert_eq!(
            parse_domain_offsets(r#"{"DomainAnnotationHorizontalOffset": "48", "DomainAnnotationVerticalOffset": null}"#),
            [8, 8]
        );

        let existing = r#"{"Language": false, "DomainColorGroupingMode": 1, "DomainAnnotationHorizontalOffset": 48, "DomainAnnotationVerticalOffset": 75}"#;
        let merged = merge_domain_offsets(Some(existing), [12, 30]);
        let value: Value = serde_json::from_str(&merged).unwrap();
        assert_eq!(value["Language"], json!(false));
        assert_eq!(value["DomainColorGroupingMode"], json!(1));
        assert_eq!(value["DomainAnnotationHorizontalOffset"], json!(12));
        assert_eq!(value["DomainAnnotationVerticalOffset"], json!(30));
        assert_eq!(parse_domain_offsets(&merged), [12, 30]);
    }

    #[test]
    fn project_data_dir_roundtrip_and_merge_keep_other_keys() {
        assert_eq!(parse_project_data_dir("not json"), None);
        assert_eq!(parse_project_data_dir(r#"{"ProjectDataDirectory": "   "}"#), None);

        let existing = r#"{"Language": true, "DomainAnnotationHorizontalOffset": 10}"#;
        let custom = Path::new(r"D:\MyData\aCRF");
        let saved = merge_project_data_dir(Some(existing), Some(custom));
        let value: Value = serde_json::from_str(&saved).unwrap();
        assert_eq!(value["Language"], json!(true));
        assert_eq!(value["DomainAnnotationHorizontalOffset"], json!(10));
        assert_eq!(parse_project_data_dir(&saved), Some(PathBuf::from(r"D:\MyData\aCRF")));

        let reset = merge_project_data_dir(Some(&saved), None);
        let reset_val: Value = serde_json::from_str(&reset).unwrap();
        assert_eq!(reset_val["Language"], json!(true));
        assert!(reset_val.get("ProjectDataDirectory").is_none());
        assert_eq!(parse_project_data_dir(&reset), None);
    }
}
