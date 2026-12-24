use std::sync::Mutex;

use rusqlite::{params, Connection, OpenFlags};

use super::resources::find_resource;
use super::Suggestion;

const INDEX_SQL: &str =
    "CREATE INDEX IF NOT EXISTS idx_suggestion_content_nocase ON suggestion (Content COLLATE NOCASE)";

static CONN: Mutex<Option<Connection>> = Mutex::new(None);

fn open_connection() -> Result<Connection, String> {
    let path = find_resource("cdisc_setting.db")
        .map_err(|_| "找不到建议数据库 cdisc_setting.db。".to_owned())?;

    let conn = Connection::open_with_flags(
        &path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .or_else(|_| {
        Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
    })
    .map_err(|e| format!("无法打开建议数据库 {}：{e}", path.display()))?;

    let _ = conn.execute_batch("PRAGMA cache_size = -4000; PRAGMA temp_store = MEMORY;");
    // Ignore errors when installed under a read-only directory.
    let _ = conn.execute(INDEX_SQL, []);
    Ok(conn)
}

pub fn query(search_text: &str) -> Result<Vec<Suggestion>, String> {
    let mut guard = CONN
        .lock()
        .map_err(|_| "建议数据库互斥锁已损坏。".to_owned())?;
    if guard.is_none() {
        *guard = Some(open_connection()?);
    }
    let conn = guard.as_ref().unwrap();

    let mut suggestions = Vec::with_capacity(50);
    let keyword = search_text.trim();
    if keyword.is_empty() {
        let mut stmt = conn
            .prepare(
                "SELECT Content, Description FROM suggestion ORDER BY Content COLLATE NOCASE LIMIT 50",
            )
            .map_err(|e| format!("查询建议失败：{e}"))?;
        let rows = stmt
            .query_map([], map_suggestion)
            .map_err(|e| format!("读取建议失败：{e}"))?;
        for row in rows {
            suggestions.push(row.map_err(|e| format!("读取建议行失败：{e}"))?);
        }
        return Ok(suggestions);
    }

    let needs_escape = keyword.contains(['%', '_']);
    if needs_escape {
        let prefix = format!("{}%", escape_like(keyword));
        let mut stmt = conn
            .prepare(
                "SELECT Content, Description FROM suggestion \
                 WHERE Content LIKE ?1 ESCAPE '\\' \
                 ORDER BY Content COLLATE NOCASE LIMIT 50",
            )
            .map_err(|e| format!("查询建议失败：{e}"))?;
        let rows = stmt
            .query_map(params![prefix], map_suggestion)
            .map_err(|e| format!("读取建议失败：{e}"))?;
        for row in rows {
            suggestions.push(row.map_err(|e| format!("读取建议行失败：{e}"))?);
        }
    } else {
        let prefix = format!("{keyword}%");
        let mut stmt = conn
            .prepare(
                "SELECT Content, Description FROM suggestion \
                 WHERE Content LIKE ?1 \
                 ORDER BY Content COLLATE NOCASE LIMIT 50",
            )
            .map_err(|e| format!("查询建议失败：{e}"))?;
        let rows = stmt
            .query_map(params![prefix], map_suggestion)
            .map_err(|e| format!("读取建议失败：{e}"))?;
        for row in rows {
            suggestions.push(row.map_err(|e| format!("读取建议行失败：{e}"))?);
        }
    }

    if suggestions.len() >= 50 {
        return Ok(suggestions);
    }

    let escaped = escape_like(keyword);
    let prefix_escaped = format!("{escaped}%");
    let contains = format!("%{escaped}%");
    let remaining = (50 - suggestions.len()) as i64;
    let mut stmt = conn
        .prepare(
            "SELECT Content, Description FROM suggestion \
             WHERE Content NOT LIKE ?1 ESCAPE '\\' \
             AND (Content LIKE ?2 ESCAPE '\\' OR (Description IS NOT NULL AND Description LIKE ?2 ESCAPE '\\')) \
             ORDER BY Content COLLATE NOCASE LIMIT ?3",
        )
        .map_err(|e| format!("查询建议失败：{e}"))?;
    let rows = stmt
        .query_map(params![prefix_escaped, contains, remaining], map_suggestion)
        .map_err(|e| format!("读取建议失败：{e}"))?;
    for row in rows {
        suggestions.push(row.map_err(|e| format!("读取建议行失败：{e}"))?);
    }
    Ok(suggestions)
}

fn map_suggestion(row: &rusqlite::Row<'_>) -> rusqlite::Result<Suggestion> {
    Ok(Suggestion {
        content: row.get(0)?,
        description: row.get(1)?,
    })
}

fn escape_like(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}
