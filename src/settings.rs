//! Persistent `settings.json` helpers compatible with the Avalonia application.
//!
//! Stores dock layout (`PanelDock` / `PdfDock`), Domain annotation offsets,
//! optional custom project data directory, and auto-update preferences using
//! a global mutex and atomic temp-file replacement.

use serde_json::{Map, Value};
use std::{fs, io::Write, path::PathBuf, sync::Mutex};
use uuid::Uuid;

use crate::dock::DockState;

static SETTINGS_LOCK: Mutex<()> = Mutex::new(());

pub const DEFAULT_DOMAIN_OFFSET: i32 = 8;
pub const MAX_DOMAIN_OFFSET: i32 = 1000;

pub fn settings_path() -> Option<PathBuf> {
    let appdata = std::env::var_os("APPDATA")?;
    Some(PathBuf::from(appdata).join("AcrfAnnotationTool").join("settings.json"))
}

fn update_settings_file(f: impl FnOnce(&mut Map<String, Value>)) -> Result<(), String> {
    let _guard = SETTINGS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some(path) = settings_path() else {
        return Err("无法定位设置目录。".into());
    };
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let mut root = fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| match value {
            Value::Object(map) => Some(map),
            _ => None,
        })
        .unwrap_or_default();
    f(&mut root);
    let text = serde_json::to_string_pretty(&Value::Object(root)).unwrap_or_else(|_| "{}".into());
    let tmp = path.with_file_name(format!(
        "settings.json.{}.{}.tmp",
        std::process::id(),
        Uuid::new_v4().simple()
    ));
    let write_res = (|| -> Result<(), String> {
        let mut file = fs::File::create(&tmp).map_err(|e| e.to_string())?;
        file.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
        file.flush().map_err(|e| e.to_string())?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp, &path) {
        let _ = fs::remove_file(&tmp);
        return Err(err.to_string());
    }
    Ok(())
}

// ---- Dock layout ----------------------------------------------------------

#[cfg_attr(not(test), allow(dead_code))]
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
#[cfg_attr(not(test), allow(dead_code))]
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
    update_settings_file(|root| {
        root.insert("PanelDock".into(), panel.to_value());
        root.insert("PdfDock".into(), pdf.to_value());
    })
}

// ---- Domain offsets -------------------------------------------------------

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
#[cfg_attr(not(test), allow(dead_code))]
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
    update_settings_file(|root| {
        root.insert("DomainAnnotationHorizontalOffset".into(), Value::from(offsets[0].clamp(0, MAX_DOMAIN_OFFSET)));
        root.insert("DomainAnnotationVerticalOffset".into(), Value::from(offsets[1].clamp(0, MAX_DOMAIN_OFFSET)));
    })
}

// ---- Project data directory -----------------------------------------------

pub fn parse_project_data_dir(json: &str) -> Option<PathBuf> {
    let value = serde_json::from_str::<Value>(json).ok()?;
    let raw = value.get("ProjectDataDirectory")?.as_str()?.trim();
    (!raw.is_empty()).then(|| PathBuf::from(raw))
}

#[cfg_attr(not(test), allow(dead_code))]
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
    update_settings_file(|root| match dir {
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
    })
}

// ---- Update settings ------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateSettings {
    pub auto_check: bool,
    pub skipped_version: Option<String>,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self {
            auto_check: true,
            skipped_version: None,
        }
    }
}

pub fn parse_update_settings(json: &str) -> UpdateSettings {
    let Ok(value) = serde_json::from_str::<Value>(json) else {
        return UpdateSettings::default();
    };
    let Some(obj) = value.as_object() else {
        return UpdateSettings::default();
    };
    let auto_check = obj
        .get("AutoCheckUpdates")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let skipped_version = obj
        .get("SkippedUpdateVersion")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    UpdateSettings {
        auto_check,
        skipped_version,
    }
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn merge_update_settings(existing: Option<&str>, settings: &UpdateSettings) -> String {
    let mut root = existing
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .and_then(|value| match value {
            Value::Object(map) => Some(map),
            _ => None,
        })
        .unwrap_or_default();
    root.insert("AutoCheckUpdates".into(), Value::Bool(settings.auto_check));
    match settings
        .skipped_version
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(ver) => {
            root.insert("SkippedUpdateVersion".into(), Value::String(ver.to_owned()));
        }
        None => {
            root.remove("SkippedUpdateVersion");
        }
    }
    serde_json::to_string_pretty(&Value::Object(root)).unwrap_or_else(|_| "{}".into())
}

pub fn load_update_settings() -> UpdateSettings {
    settings_path()
        .and_then(|path| fs::read_to_string(path).ok())
        .map_or_else(UpdateSettings::default, |text| parse_update_settings(&text))
}

pub fn save_update_settings(settings: &UpdateSettings) -> Result<(), String> {
    update_settings_file(|root| {
        root.insert("AutoCheckUpdates".into(), Value::Bool(settings.auto_check));
        match settings
            .skipped_version
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(ver) => {
                root.insert("SkippedUpdateVersion".into(), Value::String(ver.to_owned()));
            }
            None => {
                root.remove("SkippedUpdateVersion");
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dock::{
        DockLayout, DockSide, FLOATING_DEFAULT_HEIGHT, FLOATING_DEFAULT_WIDTH,
        FLOATING_MIN_HEIGHT, FLOATING_MIN_WIDTH, RATIO_MAX, RATIO_MIN,
    };
    use serde_json::json;
    use std::path::Path;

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

        // Non-positive floating sizes and mismatched Layout/Side are sanitized.
        let bad = r#"{
            "PanelDock": {"Layout": 0, "LastDocked": 0, "Side": 2, "FloatingWidth": -50, "FloatingHeight": 0},
            "PdfDock": {"Layout": 1, "LastDocked": 1, "Side": 0, "FloatingWidth": 100, "FloatingHeight": 120}
        }"#;
        let (panel, pdf) = parse_settings(bad);
        let panel = panel.unwrap();
        assert_eq!(panel.side, DockSide::Right);
        assert_eq!(panel.floating_width, FLOATING_DEFAULT_WIDTH);
        assert_eq!(panel.floating_height, FLOATING_DEFAULT_HEIGHT);
        let pdf = pdf.unwrap();
        assert_eq!(pdf.side, DockSide::Bottom);
        assert_eq!(pdf.floating_width, FLOATING_MIN_WIDTH);
        assert_eq!(pdf.floating_height, FLOATING_MIN_HEIGHT);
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

    #[test]
    fn update_settings_roundtrip_and_merge_keep_other_keys() {
        assert_eq!(parse_update_settings("not json"), UpdateSettings::default());
        assert_eq!(
            parse_update_settings(r#"{"Language": false}"#),
            UpdateSettings {
                auto_check: true,
                skipped_version: None,
            }
        );

        let existing = r#"{"Language": false, "DomainAnnotationHorizontalOffset": 12}"#;
        let settings = UpdateSettings {
            auto_check: false,
            skipped_version: Some("0.2.0".into()),
        };
        let merged = merge_update_settings(Some(existing), &settings);
        let value: Value = serde_json::from_str(&merged).unwrap();
        assert_eq!(value["Language"], json!(false));
        assert_eq!(value["DomainAnnotationHorizontalOffset"], json!(12));
        assert_eq!(value["AutoCheckUpdates"], json!(false));
        assert_eq!(value["SkippedUpdateVersion"], json!("0.2.0"));
        assert_eq!(parse_update_settings(&merged), settings);

        let cleared = UpdateSettings {
            auto_check: true,
            skipped_version: Some("   ".into()),
        };
        let merged_cleared = merge_update_settings(Some(&merged), &cleared);
        let value_cleared: Value = serde_json::from_str(&merged_cleared).unwrap();
        assert_eq!(value_cleared["Language"], json!(false));
        assert_eq!(value_cleared["AutoCheckUpdates"], json!(true));
        assert!(value_cleared.get("SkippedUpdateVersion").is_none());
        assert_eq!(
            parse_update_settings(&merged_cleared),
            UpdateSettings {
                auto_check: true,
                skipped_version: None,
            }
        );
    }
}
