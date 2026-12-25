use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, params};

use crate::model::{Callout, Row};

/// Default path for the local SQLite project database (`%APPDATA%\AcrfAnnotationTool\projects.db`).
pub const PROJECT_DB_FILENAME: &str = "projects.db";

pub fn default_project_data_dir() -> Result<PathBuf, String> {
    if let Some(appdata) = std::env::var_os("APPDATA") {
        return Ok(PathBuf::from(appdata).join("AcrfAnnotationTool"));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        return Ok(dir.to_path_buf());
    }
    std::env::current_dir().map_err(|e| format!("无法定位项目数据库目录：{e}"))
}

pub fn project_db_path() -> Result<PathBuf, String> {
    let dir = match crate::settings::load_project_data_dir() {
        Some(custom) => custom,
        None => default_project_data_dir()?,
    };
    Ok(dir.join(PROJECT_DB_FILENAME))
}

fn normalized_dir_key(path: &Path) -> String {
    let s = path.to_string_lossy().replace('/', "\\");
    let trimmed = s.trim_end_matches('\\');
    if cfg!(windows) {
        trimmed.to_ascii_lowercase()
    } else {
        trimmed.to_owned()
    }
}

pub fn same_dir(a: &Path, b: &Path) -> bool {
    normalized_dir_key(a) == normalized_dir_key(b)
}

pub fn is_custom_data_dir(db_path: &Path) -> bool {
    let (Some(parent), Ok(default_dir)) = (db_path.parent(), default_project_data_dir()) else {
        return false;
    };
    !same_dir(parent, &default_dir)
}

pub fn db_file_size(path: &Path) -> u64 {
    let main = fs::metadata(path).map_or(0, |m| m.len());
    let wal = fs::metadata(format!("{}-wal", path.display())).map_or(0, |m| m.len());
    main.saturating_add(wal)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectSummary {
    pub id: String,
    pub name: String,
    pub pdf_name: Option<String>,
    pub pdf_size: u64,
    pub spec_name: Option<String>,
    pub row_count: usize,
    pub database_index: usize,
    pub by_form: bool,
    pub chinese: bool,
    pub created_at: i64,
    pub updated_at: i64,
    pub updated_at_text: String,
}

pub struct LoadedProject {
    pub summary: ProjectSummary,
    pub pdf_data: Option<Vec<u8>>,
    pub rows: Vec<Row>,
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    if bytes == 0 {
        "0 B".into()
    } else if (bytes as f64) < KB {
        format!("{bytes} B")
    } else if (bytes as f64) < MB {
        format!("{:.0} KB", (bytes as f64 / KB).max(1.0))
    } else {
        format!("{:.1} MB", bytes as f64 / MB)
    }
}

fn now_epoch_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

fn normalize_name(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("请输入项目名称。".into());
    }
    Ok(trimmed.to_owned())
}

fn map_summary(row: &rusqlite::Row<'_>) -> rusqlite::Result<ProjectSummary> {
    let pdf_size_raw: i64 = row.get(3)?;
    let row_count_raw: i64 = row.get(5)?;
    let db_idx_raw: i64 = row.get(6)?;
    let by_form_raw: i64 = row.get(7)?;
    let chinese_raw: i64 = row.get(8)?;
    Ok(ProjectSummary {
        id: row.get(0)?,
        name: row.get(1)?,
        pdf_name: row.get(2)?,
        pdf_size: pdf_size_raw.max(0) as u64,
        spec_name: row.get(4)?,
        row_count: row_count_raw.max(0) as usize,
        database_index: db_idx_raw.max(0) as usize,
        by_form: by_form_raw != 0,
        chinese: chinese_raw != 0,
        created_at: row.get(9)?,
        updated_at: row.get(10)?,
        updated_at_text: row.get(11)?,
    })
}

const SUMMARY_SELECT: &str = "
SELECT
    p.id,
    p.name,
    p.pdf_name,
    p.pdf_size,
    p.spec_name,
    (SELECT COUNT(*) FROM project_rows r WHERE r.project_id = p.id) AS row_count,
    p.database_index,
    p.by_form,
    p.chinese,
    p.created_at,
    p.updated_at,
    strftime('%Y-%m-%d %H:%M', p.updated_at, 'unixepoch', 'localtime') AS updated_at_text
FROM projects p
";

pub struct ProjectStore {
    conn: Connection,
    path: PathBuf,
}

impl ProjectStore {
    pub fn open_default() -> Result<Self, String> {
        let path = project_db_path()?;
        Self::open_at(&path)
    }

    pub fn open_at(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .map_err(|e| format!("无法创建项目数据库目录 {}：{e}", parent.display()))?;
        }
        let conn = Connection::open(path)
            .map_err(|e| format!("无法打开项目数据库 {}：{e}", path.display()))?;
        conn.busy_timeout(Duration::from_millis(5000))
            .map_err(|e| format!("配置数据库超时失败：{e}"))?;
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA foreign_keys = ON;
            PRAGMA temp_store = MEMORY;
            PRAGMA cache_size = -4000;

            CREATE TABLE IF NOT EXISTS app_meta (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS projects (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                pdf_name TEXT,
                pdf_data BLOB,
                pdf_size INTEGER NOT NULL DEFAULT 0,
                spec_name TEXT,
                database_index INTEGER NOT NULL DEFAULT 0,
                by_form INTEGER NOT NULL DEFAULT 0,
                chinese INTEGER NOT NULL DEFAULT 0,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS project_pdfs (
                project_id TEXT PRIMARY KEY,
                pdf_data BLOB NOT NULL,
                FOREIGN KEY (project_id) REFERENCES projects(id) ON DELETE CASCADE
            );

            CREATE TABLE IF NOT EXISTS project_rows (
                project_id TEXT NOT NULL,
                row_order INTEGER NOT NULL,
                form_name TEXT,
                page_num INTEGER NOT NULL,
                var_name TEXT NOT NULL,
                text TEXT NOT NULL,
                kind TEXT NOT NULL,
                annotation_text TEXT NOT NULL,
                annotation_text_domain TEXT NOT NULL,
                annotation_dotted INTEGER NOT NULL,
                x INTEGER NOT NULL,
                y INTEGER NOT NULL,
                width INTEGER NOT NULL,
                line INTEGER NOT NULL,
                form_outline TEXT NOT NULL,
                annotation_unique_id TEXT NOT NULL,
                callout_enabled INTEGER NOT NULL,
                callout_is_left INTEGER NOT NULL,
                callout_x REAL NOT NULL,
                callout_y1 REAL NOT NULL,
                callout_y2 REAL NOT NULL,
                callout_arm_length REAL NOT NULL,
                callout_width REAL NOT NULL,
                callout_shape TEXT NOT NULL,
                is_highlighted INTEGER NOT NULL,
                PRIMARY KEY (project_id, row_order),
                FOREIGN KEY (project_id) REFERENCES projects(id) ON DELETE CASCADE
            );
            ",
        )
        .map_err(|e| format!("初始化项目数据库表失败：{e}"))?;

        let mut conn = conn;
        let has_legacy_pdf: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM projects WHERE pdf_data IS NOT NULL)",
                [],
                |row| row.get::<_, i64>(0),
            )
            .map(|v| v != 0)
            .unwrap_or(false);
        if has_legacy_pdf {
            let tx = conn
                .transaction()
                .map_err(|e| format!("开启 PDF 存储迁移事务失败：{e}"))?;
            tx.execute(
                "INSERT OR IGNORE INTO project_pdfs (project_id, pdf_data)
                 SELECT id, pdf_data FROM projects WHERE pdf_data IS NOT NULL",
                [],
            )
            .map_err(|e| format!("迁移 PDF 数据到独立表失败：{e}"))?;
            tx.execute("UPDATE projects SET pdf_data = NULL WHERE pdf_data IS NOT NULL", [])
                .map_err(|e| format!("清理旧表内联 PDF 数据失败：{e}"))?;
            tx.commit()
                .map_err(|e| format!("提交 PDF 存储迁移事务失败：{e}"))?;
        }

        Ok(Self {
            conn,
            path: path.to_path_buf(),
        })
    }

    pub fn db_path(&self) -> &Path {
        &self.path
    }

    /// Creates a compacted, WAL-free snapshot of this database at `target_dir/projects.db`.
    pub fn copy_to(&self, target_dir: &Path) -> Result<PathBuf, String> {
        fs::create_dir_all(target_dir)
            .map_err(|e| format!("无法创建目标存储目录 {}：{e}", target_dir.display()))?;
        let target_db = target_dir.join(PROJECT_DB_FILENAME);
        if target_db.exists() {
            return Err(format!("目标位置已存在 {PROJECT_DB_FILENAME}。"));
        }
        let target_str = target_db.to_string_lossy().into_owned();
        self.conn
            .execute("VACUUM INTO ?1", params![target_str])
            .map_err(|e| format!("迁移项目数据库失败：{e}"))?;
        Ok(target_db)
    }

    pub fn list_projects(&self) -> Result<Vec<ProjectSummary>, String> {
        let sql = format!("{SUMMARY_SELECT} ORDER BY p.updated_at DESC, p.created_at DESC");
        let mut stmt = self
            .conn
            .prepare(&sql)
            .map_err(|e| format!("查询项目列表失败：{e}"))?;
        let iter = stmt
            .query_map([], map_summary)
            .map_err(|e| format!("读取项目列表失败：{e}"))?;
        iter.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(|e| format!("解析项目列表失败：{e}"))
    }

    pub fn get_summary(&self, id: &str) -> Result<ProjectSummary, String> {
        let sql = format!("{SUMMARY_SELECT} WHERE p.id = ?1");
        self.conn
            .query_row(&sql, params![id], map_summary)
            .optional()
            .map_err(|e| format!("查询项目信息失败：{e}"))?
            .ok_or_else(|| "项目不存在或已被删除。".into())
    }

    pub fn create_project(
        &mut self,
        name: &str,
        pdf: Option<(String, Vec<u8>)>,
        spec: Option<(String, Vec<Row>)>,
        database_index: usize,
        by_form: bool,
        chinese: bool,
    ) -> Result<ProjectSummary, String> {
        let name = normalize_name(name)?;
        let id = uuid::Uuid::new_v4().to_string();
        let now = now_epoch_secs();
        let (pdf_name, pdf_data, pdf_size) = match pdf {
            Some((n, bytes)) => {
                let len = bytes.len() as i64;
                (Some(n), Some(bytes), len)
            }
            None => (None, None, 0),
        };
        let (spec_name, rows) = match spec {
            Some((n, r)) => (Some(n), r),
            None => (None, Vec::new()),
        };

        let tx = self
            .conn
            .transaction()
            .map_err(|e| format!("开启数据库事务失败：{e}"))?;
        tx.execute(
            "INSERT INTO projects (
                id, name, pdf_name, pdf_data, pdf_size, spec_name,
                database_index, by_form, chinese, created_at, updated_at
            ) VALUES (?1, ?2, ?3, NULL, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                id,
                name,
                pdf_name,
                pdf_size,
                spec_name,
                database_index as i64,
                i64::from(by_form),
                i64::from(chinese),
                now,
                now,
            ],
        )
        .map_err(|e| format!("创建项目失败：{e}"))?;

        if let Some(bytes) = pdf_data.as_deref() {
            tx.execute(
                "INSERT INTO project_pdfs (project_id, pdf_data) VALUES (?1, ?2)
                 ON CONFLICT(project_id) DO UPDATE SET pdf_data = excluded.pdf_data",
                params![id, bytes],
            )
            .map_err(|e| format!("保存项目 PDF 失败：{e}"))?;
        }

        insert_rows(&tx, &id, &rows)?;
        tx.commit().map_err(|e| format!("提交创建项目事务失败：{e}"))?;
        self.get_summary(&id)
    }

    pub fn load_project(&self, id: &str) -> Result<LoadedProject, String> {
        let summary = self.get_summary(id)?;
        let pdf_data: Option<Vec<u8>> = self
            .conn
            .query_row(
                "SELECT COALESCE(
                    (SELECT pdf_data FROM project_pdfs WHERE project_id = ?1),
                    (SELECT pdf_data FROM projects WHERE id = ?1)
                )",
                params![id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| format!("读取项目 PDF 失败：{e}"))?
            .flatten();

        let mut stmt = self
            .conn
            .prepare(
                "SELECT
                    form_name,
                    page_num,
                    var_name,
                    text,
                    kind,
                    annotation_text,
                    annotation_text_domain,
                    annotation_dotted,
                    x,
                    y,
                    width,
                    line,
                    form_outline,
                    annotation_unique_id,
                    callout_enabled,
                    callout_is_left,
                    callout_x,
                    callout_y1,
                    callout_y2,
                    callout_arm_length,
                    callout_width,
                    callout_shape,
                    is_highlighted
                FROM project_rows
                WHERE project_id = ?1
                ORDER BY row_order ASC",
            )
            .map_err(|e| format!("准备查询 Spec 数据失败：{e}"))?;

        let rows = stmt
            .query_map(params![id], |r| {
                let dotted: i64 = r.get(7)?;
                let callout_enabled: i64 = r.get(14)?;
                let callout_is_left: i64 = r.get(15)?;
                let is_highlighted: i64 = r.get(22)?;
                Ok(Row {
                    form_name: r.get(0)?,
                    page_num: r.get(1)?,
                    var_name: r.get(2)?,
                    text: r.get(3)?,
                    kind: r.get(4)?,
                    annotation_text: r.get(5)?,
                    annotation_text_domain: r.get(6)?,
                    annotation_dotted: dotted != 0,
                    x: r.get(8)?,
                    y: r.get(9)?,
                    width: r.get(10)?,
                    line: r.get(11)?,
                    form_outline: r.get(12)?,
                    annotation_unique_id: r.get(13)?,
                    callout: Callout {
                        callout_enabled: callout_enabled != 0,
                        callout_is_left: callout_is_left != 0,
                        callout_x: r.get(16)?,
                        callout_y1: r.get(17)?,
                        callout_y2: r.get(18)?,
                        callout_arm_length: r.get(19)?,
                        callout_width: r.get(20)?,
                        callout_shape: r.get(21)?,
                    },
                    is_highlighted: is_highlighted != 0,
                    is_selected: false,
                })
            })
            .map_err(|e| format!("读取 Spec 数据失败：{e}"))?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(|e| format!("解析 Spec 数据失败：{e}"))?;

        Ok(LoadedProject {
            summary,
            pdf_data,
            rows,
        })
    }

    pub fn update_project_pdf(
        &mut self,
        id: &str,
        pdf_name: &str,
        pdf_data: &[u8],
    ) -> Result<ProjectSummary, String> {
        let now = now_epoch_secs();
        let tx = self
            .conn
            .transaction()
            .map_err(|e| format!("开启 PDF 更新事务失败：{e}"))?;
        let changed = tx
            .execute(
                "UPDATE projects
                 SET pdf_name = ?2, pdf_data = NULL, pdf_size = ?3, updated_at = ?4
                 WHERE id = ?1",
                params![id, pdf_name, pdf_data.len() as i64, now],
            )
            .map_err(|e| format!("更新项目 PDF 信息失败：{e}"))?;
        if changed == 0 {
            return Err("项目不存在或已被删除。".into());
        }
        tx.execute(
            "INSERT INTO project_pdfs (project_id, pdf_data) VALUES (?1, ?2)
             ON CONFLICT(project_id) DO UPDATE SET pdf_data = excluded.pdf_data",
            params![id, pdf_data],
        )
        .map_err(|e| format!("更新项目 PDF 内容失败：{e}"))?;
        tx.commit().map_err(|e| format!("提交 PDF 更新事务失败：{e}"))?;
        self.get_summary(id)
    }

    pub fn update_project_spec(
        &mut self,
        id: &str,
        spec_name: Option<&str>,
        rows: &[Row],
        database_index: usize,
        by_form: bool,
        chinese: bool,
    ) -> Result<ProjectSummary, String> {
        let now = now_epoch_secs();
        let tx = self
            .conn
            .transaction()
            .map_err(|e| format!("开启 Spec 保存事务失败：{e}"))?;
        let changed = tx
            .execute(
                "UPDATE projects
                 SET spec_name = COALESCE(?2, spec_name),
                     database_index = ?3,
                     by_form = ?4,
                     chinese = ?5,
                     updated_at = ?6
                 WHERE id = ?1",
                params![
                    id,
                    spec_name,
                    database_index as i64,
                    i64::from(by_form),
                    i64::from(chinese),
                    now,
                ],
            )
            .map_err(|e| format!("更新项目状态失败：{e}"))?;
        if changed == 0 {
            return Err("项目不存在或已被删除。".into());
        }
        tx.execute("DELETE FROM project_rows WHERE project_id = ?1", params![id])
            .map_err(|e| format!("清理旧 Spec 数据失败：{e}"))?;
        insert_rows(&tx, id, rows)?;
        tx.commit().map_err(|e| format!("提交 Spec 保存事务失败：{e}"))?;
        self.get_summary(id)
    }

    pub fn rename_project(&mut self, id: &str, new_name: &str) -> Result<ProjectSummary, String> {
        let name = normalize_name(new_name)?;
        let now = now_epoch_secs();
        let changed = self
            .conn
            .execute(
                "UPDATE projects SET name = ?2, updated_at = ?3 WHERE id = ?1",
                params![id, name, now],
            )
            .map_err(|e| format!("重命名项目失败：{e}"))?;
        if changed == 0 {
            return Err("项目不存在或已被删除。".into());
        }
        self.get_summary(id)
    }

    pub fn delete_project(&mut self, id: &str) -> Result<(), String> {
        let tx = self
            .conn
            .transaction()
            .map_err(|e| format!("开启删除项目事务失败：{e}"))?;
        tx.execute("DELETE FROM projects WHERE id = ?1", params![id])
            .map_err(|e| format!("删除项目失败：{e}"))?;
        tx.execute(
            "DELETE FROM app_meta WHERE key = 'last_project_id' AND value = ?1",
            params![id],
        )
        .map_err(|e| format!("清理最近打开项目记录失败：{e}"))?;
        tx.commit().map_err(|e| format!("提交删除项目事务失败：{e}"))?;
        Ok(())
    }

    pub fn get_last_project_id(&self) -> Result<Option<String>, String> {
        self.conn
            .query_row(
                "SELECT value FROM app_meta WHERE key = 'last_project_id'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| format!("读取最近打开项目失败：{e}"))
    }

    pub fn set_last_project_id(&self, id: Option<&str>) -> Result<(), String> {
        match id {
            Some(id) => self
                .conn
                .execute(
                    "INSERT INTO app_meta (key, value) VALUES ('last_project_id', ?1)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    params![id],
                )
                .map_err(|e| format!("保存最近打开项目失败：{e}"))?,
            None => self
                .conn
                .execute("DELETE FROM app_meta WHERE key = 'last_project_id'", [])
                .map_err(|e| format!("清除最近打开项目失败：{e}"))?,
        };
        Ok(())
    }
}

fn insert_rows(tx: &rusqlite::Transaction<'_>, project_id: &str, rows: &[Row]) -> Result<(), String> {
    if rows.is_empty() {
        return Ok(());
    }
    let mut stmt = tx
        .prepare(
            "INSERT INTO project_rows (
                project_id, row_order, form_name, page_num, var_name, text, kind,
                annotation_text, annotation_text_domain, annotation_dotted,
                x, y, width, line, form_outline, annotation_unique_id,
                callout_enabled, callout_is_left, callout_x, callout_y1, callout_y2,
                callout_arm_length, callout_width, callout_shape, is_highlighted
            ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, ?7,
                ?8, ?9, ?10,
                ?11, ?12, ?13, ?14, ?15, ?16,
                ?17, ?18, ?19, ?20, ?21,
                ?22, ?23, ?24, ?25
            )",
        )
        .map_err(|e| format!("准备写入 Spec 数据失败：{e}"))?;

    for (idx, r) in rows.iter().enumerate() {
        stmt.execute(params![
            project_id,
            idx as i64,
            r.form_name,
            r.page_num,
            r.var_name,
            r.text,
            r.kind,
            r.annotation_text,
            r.annotation_text_domain,
            i64::from(r.annotation_dotted),
            r.x,
            r.y,
            r.width,
            r.line,
            r.form_outline,
            r.annotation_unique_id,
            i64::from(r.callout.callout_enabled),
            i64::from(r.callout.callout_is_left),
            r.callout.callout_x,
            r.callout.callout_y1,
            r.callout.callout_y2,
            r.callout.callout_arm_length,
            r.callout.callout_width,
            r.callout.callout_shape,
            i64::from(r.is_highlighted),
        ])
        .map_err(|e| format!("写入第 {} 行 Spec 数据失败：{e}", idx + 1))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_db() -> PathBuf {
        std::env::temp_dir().join(format!("acrf-project-test-{}.db", uuid::Uuid::new_v4().simple()))
    }

    fn sample_rows() -> Vec<Row> {
        vec![
            Row {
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
                width: 96,
                line: 2,
                form_outline: "DM".into(),
                annotation_unique_id: "uid-1".into(),
                callout: Callout {
                    callout_enabled: true,
                    callout_is_left: false,
                    callout_x: 90.5,
                    callout_y1: 360.25,
                    callout_y2: 320.75,
                    callout_arm_length: 10.0,
                    callout_width: 48.0,
                    callout_shape: "LeftBracket".into(),
                },
                is_highlighted: true,
                is_selected: true,
            },
            Row {
                form_name: None,
                page_num: 3,
                var_name: "SV.VISDAT".into(),
                text: "Visit Date".into(),
                kind: "VARIABLE".into(),
                annotation_text: "SVDTC in SUPPSV".into(),
                annotation_text_domain: "SV".into(),
                annotation_dotted: false,
                x: 200,
                y: 500,
                width: 110,
                line: 1,
                form_outline: "SV".into(),
                annotation_unique_id: "uid-2".into(),
                callout: Callout::default(),
                is_highlighted: false,
                is_selected: false,
            },
        ]
    }

    fn cleanup_db(path: &Path) {
        let _ = fs::remove_file(path);
        let _ = fs::remove_file(path.with_extension("db-wal"));
        let _ = fs::remove_file(path.with_extension("db-shm"));
    }

    #[test]
    fn project_store_is_send() {
        fn assert_send<T: Send>() {}
        assert_send::<ProjectStore>();
    }

    #[test]
    fn create_list_load_roundtrip_preserves_pdf_and_all_row_fields() {
        let db = temp_db();
        let mut store = ProjectStore::open_at(&db).unwrap();
        let pdf_bytes = b"%PDF-1.7 fake payload".to_vec();
        let rows = sample_rows();

        let created = store
            .create_project(
                "  Study ABC-001  ",
                Some(("study.pdf".into(), pdf_bytes.clone())),
                Some(("spec_v1.xlsx".into(), rows.clone())),
                2,
                true,
                true,
            )
            .unwrap();
        assert_eq!(created.name, "Study ABC-001");
        assert_eq!(created.pdf_name.as_deref(), Some("study.pdf"));
        assert_eq!(created.pdf_size, pdf_bytes.len() as u64);
        assert_eq!(created.spec_name.as_deref(), Some("spec_v1.xlsx"));
        assert_eq!(created.row_count, 2);
        assert_eq!(created.database_index, 2);
        assert!(created.by_form);
        assert!(created.chinese);

        let list = store.list_projects().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, created.id);
        assert_eq!(list[0].row_count, 2);

        let loaded = store.load_project(&created.id).unwrap();
        assert_eq!(loaded.pdf_data.as_deref(), Some(pdf_bytes.as_slice()));
        assert_eq!(loaded.rows.len(), 2);
        assert!(!loaded.rows[0].is_selected, "is_selected must reset on load");
        let mut expected0 = rows[0].clone();
        expected0.is_selected = false;
        assert_eq!(loaded.rows[0], expected0);
        assert_eq!(loaded.rows[1], rows[1]);

        cleanup_db(&db);
    }

    #[test]
    fn update_pdf_and_update_spec_persist_changes_and_preserve_spec_name_when_none() {
        let db = temp_db();
        let mut store = ProjectStore::open_at(&db).unwrap();
        let created = store
            .create_project("Demo", None, Some(("init.xlsx".into(), sample_rows())), 0, false, false)
            .unwrap();
        assert!(created.pdf_name.is_none());

        let new_pdf = b"%PDF-1.4 replaced".to_vec();
        let after_pdf = store
            .update_project_pdf(&created.id, "crf.pdf", &new_pdf)
            .unwrap();
        assert_eq!(after_pdf.pdf_name.as_deref(), Some("crf.pdf"));
        assert_eq!(after_pdf.pdf_size, new_pdf.len() as u64);

        let mut updated_rows = sample_rows();
        updated_rows[0].annotation_text = "MODIFIED".into();
        updated_rows.truncate(1);

        let after_spec = store
            .update_project_spec(&created.id, None, &updated_rows, 4, true, true)
            .unwrap();
        assert_eq!(after_spec.spec_name.as_deref(), Some("init.xlsx"));
        assert_eq!(after_spec.row_count, 1);
        assert_eq!(after_spec.database_index, 4);
        assert!(after_spec.by_form);
        assert!(after_spec.chinese);

        let loaded = store.load_project(&created.id).unwrap();
        assert_eq!(loaded.pdf_data.as_deref(), Some(new_pdf.as_slice()));
        assert_eq!(loaded.rows.len(), 1);
        assert_eq!(loaded.rows[0].annotation_text, "MODIFIED");

        cleanup_db(&db);
    }

    #[test]
    fn rename_and_delete_cascade_and_clear_last_project_id() {
        let db = temp_db();
        let mut store = ProjectStore::open_at(&db).unwrap();
        let created = store
            .create_project("Old Name", None, Some(("s.xlsx".into(), sample_rows())), 0, false, false)
            .unwrap();
        store.set_last_project_id(Some(&created.id)).unwrap();
        assert_eq!(store.get_last_project_id().unwrap().as_deref(), Some(created.id.as_str()));

        let renamed = store.rename_project(&created.id, "  New Name ").unwrap();
        assert_eq!(renamed.name, "New Name");

        store.delete_project(&created.id).unwrap();
        assert!(store.list_projects().unwrap().is_empty());
        assert!(store.get_last_project_id().unwrap().is_none());

        let orphan_rows: i64 = store
            .conn
            .query_row(
                "SELECT COUNT(*) FROM project_rows WHERE project_id = ?1",
                params![created.id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(orphan_rows, 0);

        cleanup_db(&db);
    }

    #[test]
    fn rejects_empty_project_name() {
        let db = temp_db();
        let mut store = ProjectStore::open_at(&db).unwrap();
        assert!(store.create_project("   ", None, None, 0, false, false).is_err());
        let p = store.create_project("Valid", None, None, 0, false, false).unwrap();
        assert!(store.rename_project(&p.id, "\t ").is_err());
        cleanup_db(&db);
    }

    #[test]
    fn copy_to_vacuums_live_wal_db_with_pdf_and_rows() {
        let src_db = temp_db();
        let target_dir = std::env::temp_dir().join(format!(
            "acrf-migrate-目标-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let mut store = ProjectStore::open_at(&src_db).unwrap();
        let pdf_bytes = b"%PDF-1.7 live wal snapshot".to_vec();
        let rows = sample_rows();
        let created = store
            .create_project(
                "Migrate Study",
                Some(("m.pdf".into(), pdf_bytes.clone())),
                Some(("m.xlsx".into(), rows.clone())),
                1,
                true,
                true,
            )
            .unwrap();
        store.set_last_project_id(Some(&created.id)).unwrap();

        let copied_db = store.copy_to(&target_dir).unwrap();
        assert!(copied_db.is_file());
        assert!(store.copy_to(&target_dir).is_err(), "must not overwrite existing DB");

        let copied = ProjectStore::open_at(&copied_db).unwrap();
        assert_eq!(copied.get_last_project_id().unwrap().as_deref(), Some(created.id.as_str()));
        let loaded = copied.load_project(&created.id).unwrap();
        assert_eq!(loaded.summary.name, "Migrate Study");
        assert_eq!(loaded.pdf_data.as_deref(), Some(pdf_bytes.as_slice()));
        assert_eq!(loaded.rows.len(), 2);
        let mut expected0 = rows[0].clone();
        expected0.is_selected = false;
        assert_eq!(loaded.rows[0], expected0);
        assert_eq!(loaded.rows[1], rows[1]);
        assert!(db_file_size(&copied_db) > 0);

        drop(copied);
        drop(store);
        cleanup_db(&src_db);
        cleanup_db(&copied_db);
        let _ = fs::remove_dir_all(&target_dir);
    }

    #[test]
    fn migrates_legacy_inline_pdf_data_to_project_pdfs_table() {
        let db = temp_db();
        let pdf_bytes = b"%PDF-1.7 legacy inline blob".to_vec();
        {
            let conn = Connection::open(&db).unwrap();
            conn.execute_batch(
                "CREATE TABLE projects (
                    id TEXT PRIMARY KEY,
                    name TEXT NOT NULL,
                    pdf_name TEXT,
                    pdf_data BLOB,
                    pdf_size INTEGER NOT NULL DEFAULT 0,
                    spec_name TEXT,
                    database_index INTEGER NOT NULL DEFAULT 0,
                    by_form INTEGER NOT NULL DEFAULT 0,
                    chinese INTEGER NOT NULL DEFAULT 0,
                    created_at INTEGER NOT NULL,
                    updated_at INTEGER NOT NULL
                );",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO projects (
                    id, name, pdf_name, pdf_data, pdf_size, created_at, updated_at
                ) VALUES ('legacy-1', 'Legacy Study', 'old.pdf', ?1, ?2, 1, 1)",
                params![pdf_bytes, pdf_bytes.len() as i64],
            )
            .unwrap();
        }

        let mut store = ProjectStore::open_at(&db).unwrap();
        let inline_after: Option<Vec<u8>> = store
            .conn
            .query_row("SELECT pdf_data FROM projects WHERE id = 'legacy-1'", [], |r| r.get(0))
            .unwrap();
        assert!(inline_after.is_none(), "legacy inline blob must be cleared after migration");

        let loaded = store.load_project("legacy-1").unwrap();
        assert_eq!(loaded.pdf_data.as_deref(), Some(pdf_bytes.as_slice()));

        store
            .update_project_spec("legacy-1", Some("spec.xlsx"), &sample_rows(), 0, false, false)
            .unwrap();
        let reloaded = store.load_project("legacy-1").unwrap();
        assert_eq!(reloaded.pdf_data.as_deref(), Some(pdf_bytes.as_slice()));
        assert_eq!(reloaded.rows.len(), 2);

        drop(store);
        cleanup_db(&db);
    }
}
