pub mod crf;
pub mod excel;
pub mod pdf_annot;
pub mod pdfium;
pub mod project;
pub mod resources;
pub mod suggest;
pub mod updater;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Deserialize;

use crate::model::{Annotation, Page, Row};

use self::pdfium::PdfiumDocument;

pub struct Opened {
    pub pages: Vec<Page>,
    pub annotations: Vec<Annotation>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Suggestion {
    pub content: String,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// Pure-Rust in-process document engine (zero .NET dependency).
pub struct Engine {
    document: Option<PdfiumDocument>,
    snapshot: Option<Arc<[u8]>>,
    current_path: Option<PathBuf>,
}

impl Engine {
    pub fn start() -> Result<Self, String> {
        Ok(Self {
            document: None,
            snapshot: None,
            current_path: None,
        })
    }

    pub fn is_faulted(&self) -> bool {
        false
    }

    #[cfg(test)]
    pub fn open(&mut self, path: &Path) -> Result<Opened, String> {
        let full = normalize_path(path)?;
        let bytes = std::fs::read(&full)
            .map_err(|e| format!("无法读取 PDF 文件 {}：{e}", full.display()))?;
        self.open_bytes(bytes, Some(full))
    }

    pub fn open_bytes(
        &mut self,
        bytes: Vec<u8>,
        source_path: Option<PathBuf>,
    ) -> Result<Opened, String> {
        self.open_arc(Arc::from(bytes), source_path)
    }

    pub fn open_arc(
        &mut self,
        data: Arc<[u8]>,
        source_path: Option<PathBuf>,
    ) -> Result<Opened, String> {
        let candidate = PdfiumDocument::open(Arc::clone(&data))?;
        let annotations = pdf_annot::load_free_text_annotations(&data)?;
        let pages = candidate.pages.clone();
        self.document = Some(candidate);
        self.snapshot = Some(data);
        self.current_path = source_path;
        Ok(Opened { pages, annotations })
    }

    pub fn clear(&mut self) {
        self.document = None;
        self.snapshot = None;
        self.current_path = None;
    }

    #[allow(dead_code)]
    pub fn snapshot_bytes(&self) -> Option<Vec<u8>> {
        self.snapshot.as_deref().map(|bytes| bytes.to_vec())
    }

    pub fn snapshot_arc(&self) -> Option<Arc<[u8]>> {
        self.snapshot.as_ref().map(Arc::clone)
    }

    pub fn render(&mut self, page: usize, scale: f64) -> Result<Frame, String> {
        let doc = self
            .document
            .as_ref()
            .ok_or_else(|| "没有打开的 PDF 文档。".to_owned())?;
        doc.render(page, scale)
    }

    pub fn import(&mut self, path: &Path) -> Result<Vec<Row>, String> {
        excel::import(path)
    }

    pub fn export(&mut self, path: &Path, rows: &[Row]) -> Result<(), String> {
        excel::export(path, rows)
    }

    pub fn suggest(&mut self, context: &str) -> Result<Vec<Suggestion>, String> {
        suggest::query(context)
    }

    pub fn extract(&mut self, database: &str) -> Result<Vec<Row>, String> {
        let doc = self
            .document
            .as_ref()
            .ok_or_else(|| "没有打开的 PDF 文档。".to_owned())?;
        crf::extract(doc, database)
    }

    pub fn save(
        &mut self,
        path: &Path,
        flatten: bool,
        annotations: &[Annotation],
    ) -> Result<(), String> {
        let snapshot = self
            .snapshot
            .as_deref()
            .ok_or_else(|| "没有打开的 PDF 文档。".to_owned())?;
        let full = normalize_path(path)?;
        if let Some(current) = self.current_path.as_ref()
            && full
                .to_string_lossy()
                .eq_ignore_ascii_case(&current.to_string_lossy())
        {
            return Err("不能覆盖当前已打开的源 PDF，请指定其他输出路径。".to_owned());
        }
        if flatten {
            pdf_annot::save_free_text_annotations_flattened(snapshot, &full, annotations)
        } else {
            pdf_annot::save_free_text_annotations(snapshot, &full, annotations)
        }
    }
}

fn normalize_path(path: &Path) -> Result<PathBuf, String> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(std::env::current_dir()
            .map_err(|e| format!("获取当前目录失败：{e}"))?
            .join(path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use crate::model::{Border, Callout, Horizontal, Vertical};

    #[test]
    fn engine_is_send_for_mutex_sharing() {
        fn assert_send<T: Send>() {}
        assert_send::<Engine>();
    }

    #[test]
    fn finds_shipped_resources() {
        assert!(resources::find_resource("pdfium.dll").is_ok());
        assert!(resources::find_resource("cdisc_setting.db").is_ok());
        assert!(resources::font_bytes(resources::FontFace::Regular).is_some());
        assert!(resources::font_bytes(resources::FontFace::Unicode).is_some());
    }

    #[test]
    fn suggest_queries_cdisc_database() {
        let mut engine = Engine::start().unwrap();
        let all = engine.suggest("").unwrap();
        assert!(!all.is_empty());
        assert!(all.len() <= 50);
        let subj = engine.suggest("SUBJID").unwrap();
        assert!(!subj.is_empty());
    }

    #[test]
    fn excel_export_and_import_roundtrip() {
        let tmp = std::env::temp_dir().join(format!("acrf-test-{}.xlsx", uuid::Uuid::new_v4().simple()));
        let rows = vec![Row {
            form_name: Some("Demographics".into()),
            page_num: 2,
            var_name: "DM.SUBJID".into(),
            text: "Subject ID".into(),
            kind: "VARIABLE".into(),
            annotation_text: "受试者编号 SUBJID".into(),
            annotation_text_domain: "DM".into(),
            annotation_dotted: true,
            x: 120,
            y: 340,
            width: 88,
            line: 1,
            form_outline: "DM".into(),
            annotation_unique_id: "id-1".into(),
            callout: Callout {
                callout_enabled: true,
                callout_shape: "OpenArrow".into(),
                callout_x: 100.5,
                callout_y1: 350.0,
                callout_y2: 330.0,
                callout_arm_length: 9.0,
                callout_width: 42.0,
                callout_is_left: false,
            },
            is_highlighted: true,
            is_selected: false,
        }];
        let mut engine = Engine::start().unwrap();
        engine.export(&tmp, &rows).unwrap();
        let loaded = engine.import(&tmp).unwrap();
        let _ = fs::remove_file(&tmp);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].annotation_text, "受试者编号 SUBJID");
        assert_eq!(loaded[0].page_num, 2);
        assert!(loaded[0].annotation_dotted);
        assert!(loaded[0].callout.callout_enabled);
        assert_eq!(loaded[0].callout.callout_arm_length, 9.0);
        assert!(loaded[0].is_highlighted);
    }

    #[test]
    fn pdf_open_render_save_reload_and_flatten() {
        let sample = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/debug/smoke_1221/synthetic.pdf");
        if !sample.is_file() {
            return;
        }
        let mut engine = Engine::start().unwrap();
        let opened = engine.open(&sample).unwrap();
        assert!(!opened.pages.is_empty());
        let frame = engine.render(0, 1.0).unwrap();
        assert!(frame.width > 0 && frame.height > 0);
        assert_eq!(frame.pixels.len(), (frame.width * frame.height * 4) as usize);

        let annots = vec![
            Annotation {
                id: "annot-en".into(),
                page_index: 0,
                pdf_x: 100.0,
                pdf_y: 200.0,
                width: 120.0,
                height: 24.0,
                text: "SUBJID".into(),
                font_family: "Arial".into(),
                font_size: 12.0,
                border_style: Border::Dashed,
                horizontal_text_alignment: Horizontal::Center,
                vertical_text_alignment: Vertical::Center,
                ..Annotation::default()
            },
            Annotation {
                id: "annot-zh".into(),
                page_index: 0,
                pdf_x: 100.0,
                pdf_y: 260.0,
                width: 160.0,
                height: 24.0,
                text: "受试者编号".into(),
                font_family: "Arial Unicode MS".into(),
                font_size: 12.0,
                callout: Callout {
                    callout_enabled: true,
                    callout_shape: "OpenArrow".into(),
                    callout_x: 60.0,
                    callout_y1: 272.0,
                    callout_y2: 272.0,
                    callout_arm_length: 8.0,
                    callout_width: 40.0,
                    callout_is_left: true,
                },
                ..Annotation::default()
            },
        ];

        let editable = std::env::temp_dir().join(format!("acrf-edit-{}.pdf", uuid::Uuid::new_v4().simple()));
        let flattened = std::env::temp_dir().join(format!("acrf-flat-{}.pdf", uuid::Uuid::new_v4().simple()));
        engine.save(&editable, false, &annots).unwrap();
        engine.save(&flattened, true, &annots).unwrap();

        let reloaded = engine.open(&editable).unwrap();
        assert_eq!(reloaded.annotations.len(), 2);
        assert!(reloaded.annotations.iter().any(|a| a.text == "SUBJID" && a.border_style == Border::Dashed));
        assert!(reloaded.annotations.iter().any(|a| a.text == "受试者编号" && a.callout.callout_enabled));

        let flat_opened = engine.open(&flattened).unwrap();
        assert!(flat_opened.annotations.is_empty());
        let flat_frame = engine.render(0, 1.0).unwrap();
        assert!(flat_frame.width > 0);

        let _ = fs::remove_file(&editable);
        let _ = fs::remove_file(&flattened);
    }

    #[test]
    fn open_bytes_and_clear_work_without_source_path() {
        let mut engine = Engine::start().unwrap();
        engine.clear();
        let tmp = std::env::temp_dir().join(format!("acrf-clear-{}.pdf", uuid::Uuid::new_v4().simple()));
        assert!(engine.save(&tmp, false, &[]).is_err());

        let sample = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/debug/smoke_1221/synthetic.pdf");
        if !sample.is_file() {
            return;
        }
        let bytes = fs::read(&sample).unwrap();
        let opened = engine.open_bytes(bytes, None).unwrap();
        assert!(!opened.pages.is_empty());
        engine.save(&tmp, false, &[]).unwrap();
        assert!(tmp.is_file());
        let _ = fs::remove_file(&tmp);
    }

    #[test]
    fn imports_synthetic_xlsx_if_present() {
        let sample = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/debug/smoke_1221/synthetic.xlsx");
        if !sample.is_file() {
            return;
        }
        let mut engine = Engine::start().unwrap();
        let rows = engine.import(&sample).unwrap();
        assert!(!rows.is_empty());
    }
}
