use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufReader, Read, Write};
use std::path::Path;

use quick_xml::events::{BytesDecl, BytesEnd, BytesStart, BytesText, Event};
use quick_xml::{Reader, Writer};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::model::{Callout, Row};

const MAIN_NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const RELS_NS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const DOC_RELS_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const CONTENT_TYPES_NS: &str = "http://schemas.openxmlformats.org/package/2006/content-types";

const HEADERS: [&str; 23] = [
    "Form名称",
    "页码",
    "变量名称",
    "文本",
    "类型",
    "注释文本",
    "注释文本所属域",
    "虚线框",
    "X轴",
    "Y轴",
    "宽度",
    "行数",
    "Form书签名称",
    "注释唯一标识",
    "Callout显示",
    "Callout形状",
    "Callout X",
    "Callout Y1",
    "Callout Y2",
    "Callout臂长",
    "Callout宽度",
    "Callout是否左侧",
    "是否高亮",
];

pub fn import(path: &Path) -> Result<Vec<Row>, String> {
    let file = File::open(path).map_err(|e| format!("无法打开 Excel 文件 {}：{e}", path.display()))?;
    let mut archive = ZipArchive::new(BufReader::new(file))
        .map_err(|e| format!("Excel 文件格式无效：{e}"))?;

    let shared_strings = read_shared_strings(&mut archive)?;
    let worksheets = find_worksheets(&mut archive)?;
    if worksheets.is_empty() {
        return Err("Excel 文件中找不到工作表。".to_owned());
    }

    let mut sheet_names = Vec::with_capacity(worksheets.len());
    for (name, ws_path) in worksheets {
        sheet_names.push(name);
        let Some(xml) = read_entry_string(&mut archive, &ws_path)? else {
            continue;
        };
        if let Some(rows) = try_import_worksheet(&xml, &shared_strings)? {
            return Ok(rows);
        }
    }

    let names = sheet_names.join("、");
    if sheet_names.iter().any(|n| n.eq_ignore_ascii_case("Variables"))
        && sheet_names.iter().any(|n| n.eq_ignore_ascii_case("Datasets"))
    {
        return Err(format!(
            "该文件看起来是 Define 工作簿（工作表：{names}），不是注释 Spec。请导入 aCRF-annotations 注释 Spec（表头需包含“Form名称”“页码”“变量名称”等列）。"
        ));
    }

    Err(format!(
        "不是有效的注释 Spec：未找到包含“Form名称”“页码”“变量名称”等表头的工作表。文件中的工作表：{names}。"
    ))
}

pub fn export(path: &Path, rows: &[Row]) -> Result<(), String> {
    let full = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| format!("获取当前目录失败：{e}"))?
            .join(path)
    };
    if let Some(parent) = full.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("创建输出目录失败：{e}"))?;
        }
    }
    let tmp = full.with_file_name(format!(
        "{}.{}.tmp",
        full.file_name().unwrap_or_default().to_string_lossy(),
        uuid::Uuid::new_v4().simple()
    ));

    let write_res = (|| -> Result<(), String> {
        let file = File::create(&tmp).map_err(|e| format!("创建临时 Excel 文件失败：{e}"))?;
        let mut zip = ZipWriter::new(file);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        write_zip_xml(&mut zip, "[Content_Types].xml", opts, write_content_types)?;
        write_zip_xml(&mut zip, "_rels/.rels", opts, write_package_rels)?;
        write_zip_xml(&mut zip, "xl/workbook.xml", opts, write_workbook)?;
        write_zip_xml(&mut zip, "xl/_rels/workbook.xml.rels", opts, write_workbook_rels)?;
        write_zip_xml(&mut zip, "xl/worksheets/sheet1.xml", opts, |w| write_worksheet(w, rows))?;
        zip.finish().map_err(|e| format!("完成 Excel ZIP 失败：{e}"))?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp, &full) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("写入 Excel 文件失败：{err}"));
    }
    Ok(())
}

fn read_entry_string<R: Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    name: &str,
) -> Result<Option<String>, String> {
    let mut entry = match archive.by_name(name) {
        Ok(e) => e,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(e) => return Err(format!("读取 Excel 内部条目 {name} 失败：{e}")),
    };
    let mut s = String::new();
    entry
        .read_to_string(&mut s)
        .map_err(|e| format!("解析 Excel 内部条目 {name} UTF-8 失败：{e}"))?;
    Ok(Some(s))
}

fn find_worksheets<R: Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
) -> Result<Vec<(String, String)>, String> {
    let workbook_xml = read_entry_string(archive, "xl/workbook.xml")?
        .ok_or_else(|| "Excel 文件中找不到 workbook.xml。".to_owned())?;

    let mut targets = HashMap::new();
    if let Some(rels_xml) = read_entry_string(archive, "xl/_rels/workbook.xml.rels")? {
        let mut reader = Reader::from_str(&rels_xml);
        reader.config_mut().trim_text(false);
        let mut buf = Vec::new();
        loop {
            match reader.read_event_into(&mut buf) {
                Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                    if local_name(e.name().as_ref()) == b"Relationship" {
                        let id = attr_val(&e, b"Id");
                        let target = attr_val(&e, b"Target");
                        if let (Some(id), Some(target)) = (id, target) {
                            if !id.trim().is_empty() && !target.trim().is_empty() {
                                targets.insert(id, normalize_package_path(&target));
                            }
                        }
                    }
                }
                Ok(Event::Eof) => break,
                Err(e) => return Err(format!("解析 workbook.xml.rels 失败：{e}")),
                _ => {}
            }
            buf.clear();
        }
    }

    let mut sheets = Vec::new();
    let mut reader = Reader::from_str(&workbook_xml);
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();
    let mut index = 0usize;
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                if local_name(e.name().as_ref()) == b"sheet" {
                    index += 1;
                    let name = attr_val(&e, b"name").unwrap_or_else(|| format!("Sheet{index}"));
                    let rid = attr_val_local(&e, b"id");
                    let path = rid
                        .and_then(|id| targets.get(&id).cloned())
                        .unwrap_or_else(|| format!("xl/worksheets/sheet{index}.xml"));
                    sheets.push((name, path));
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(format!("解析 workbook.xml 失败：{e}")),
            _ => {}
        }
        buf.clear();
    }

    if sheets.is_empty() {
        sheets.push(("Sheet1".to_owned(), "xl/worksheets/sheet1.xml".to_owned()));
    }
    Ok(sheets)
}

fn read_shared_strings<R: Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
) -> Result<Vec<String>, String> {
    let Some(xml) = read_entry_string(archive, "xl/sharedStrings.xml")? else {
        return Ok(Vec::new());
    };
    let mut reader = Reader::from_str(&xml);
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();
    let mut out = Vec::new();
    let mut in_si = false;
    let mut in_t = false;
    let mut cur = String::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => match local_name(e.name().as_ref()) {
                b"si" => {
                    in_si = true;
                    cur.clear();
                }
                b"t" if in_si => in_t = true,
                _ => {}
            },
            Ok(Event::Empty(e)) => {
                if local_name(e.name().as_ref()) == b"si" {
                    out.push(String::new());
                }
            }
            Ok(Event::Text(e)) if in_si && in_t => {
                let s = e.decode().map_err(|err| format!("解析 sharedStrings 失败：{err}"))?;
                cur.push_str(&s);
            }
            Ok(Event::GeneralRef(e)) if in_si && in_t => {
                push_general_ref(&mut cur, &e);
            }
            Ok(Event::CData(e)) if in_si && in_t => {
                cur.push_str(&String::from_utf8_lossy(e.as_ref()));
            }
            Ok(Event::End(e)) => match local_name(e.name().as_ref()) {
                b"t" => in_t = false,
                b"si" => {
                    in_si = false;
                    in_t = false;
                    out.push(std::mem::take(&mut cur));
                }
                _ => {}
            },
            Ok(Event::Eof) => break,
            Err(e) => return Err(format!("解析 sharedStrings.xml 失败：{e}")),
            _ => {}
        }
        buf.clear();
    }
    Ok(out)
}

fn try_import_worksheet(xml: &str, shared_strings: &[String]) -> Result<Option<Vec<Row>>, String> {
    const MAX_ROWS_BEFORE_HEADER: usize = 10;

    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();

    let mut rows = Vec::new();
    let mut saw_header = false;
    let mut rows_before_header = 0usize;

    let mut in_row = false;
    let mut cur_row: Vec<Option<String>> = Vec::new();
    let mut next_col = 0usize;

    let mut in_cell = false;
    let mut cell_col = 0usize;
    let mut cell_type = String::new();
    let mut in_is = false;
    let mut in_v = false;
    let mut in_t = false;
    let mut cell_text = String::new();

    let flush_row = |cur_row: &mut Vec<Option<String>>,
                     saw_header: &mut bool,
                     rows_before_header: &mut usize,
                     rows: &mut Vec<Row>|
     -> Option<bool> {
        let values = std::mem::take(cur_row);
        if is_empty_row(&values) {
            return None;
        }
        if !*saw_header {
            if is_header_row(&values) {
                *saw_header = true;
                return None;
            }
            *rows_before_header += 1;
            if *rows_before_header >= MAX_ROWS_BEFORE_HEADER {
                return Some(true); // abort sheet
            }
            return None;
        }
        rows.push(parse_annotation(&values));
        None
    };

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => match local_name(e.name().as_ref()) {
                b"row" => {
                    in_row = true;
                    cur_row.clear();
                    next_col = 0;
                }
                b"c" if in_row => {
                    in_cell = true;
                    cell_col = attr_val(&e, b"r")
                        .as_deref()
                        .and_then(parse_column_index)
                        .unwrap_or(next_col);
                    cell_type = attr_val(&e, b"t").unwrap_or_default();
                    in_is = false;
                    in_v = false;
                    in_t = false;
                    cell_text.clear();
                }
                b"is" if in_cell => in_is = true,
                b"v" if in_cell && !in_is => in_v = true,
                b"t" if in_cell && in_is => in_t = true,
                _ => {}
            },
            Ok(Event::Empty(e)) => {
                if in_row && local_name(e.name().as_ref()) == b"c" {
                    let col = attr_val(&e, b"r")
                        .as_deref()
                        .and_then(parse_column_index)
                        .unwrap_or(next_col);
                    next_col = next_col.max(col.saturating_add(1));
                    if col < HEADERS.len() {
                        while cur_row.len() <= col {
                            cur_row.push(None);
                        }
                        cur_row[col] = Some(String::new());
                    }
                }
            }
            Ok(Event::Text(e)) if in_cell && (in_v || in_t) => {
                let s = e.decode().map_err(|err| format!("解析工作表文本失败：{err}"))?;
                cell_text.push_str(&s);
            }
            Ok(Event::GeneralRef(e)) if in_cell && (in_v || in_t) => {
                push_general_ref(&mut cell_text, &e);
            }
            Ok(Event::CData(e)) if in_cell && (in_v || in_t) => {
                cell_text.push_str(&String::from_utf8_lossy(e.as_ref()));
            }
            Ok(Event::End(e)) => match local_name(e.name().as_ref()) {
                b"t" => in_t = false,
                b"v" => in_v = false,
                b"is" => in_is = false,
                b"c" if in_cell => {
                    in_cell = false;
                    let mut val = std::mem::take(&mut cell_text);
                    if cell_type.eq_ignore_ascii_case("s") {
                        if let Ok(idx) = val.trim().parse::<usize>() {
                            if let Some(s) = shared_strings.get(idx) {
                                val = s.clone();
                            }
                        }
                    } else if cell_type.eq_ignore_ascii_case("b") {
                        val = if val == "1" { "TRUE".to_owned() } else { "FALSE".to_owned() };
                    }
                    next_col = next_col.max(cell_col.saturating_add(1));
                    if cell_col < HEADERS.len() {
                        while cur_row.len() <= cell_col {
                            cur_row.push(None);
                        }
                        cur_row[cell_col] = Some(val);
                    }
                }
                b"row" if in_row => {
                    in_row = false;
                    if flush_row(&mut cur_row, &mut saw_header, &mut rows_before_header, &mut rows) == Some(true) {
                        return Ok(None);
                    }
                }
                _ => {}
            },
            Ok(Event::Eof) => break,
            Err(e) => return Err(format!("解析工作表 XML 失败：{e}")),
            _ => {}
        }
        buf.clear();
    }

    Ok(saw_header.then_some(rows))
}

fn parse_annotation(values: &[Option<String>]) -> Row {
    let get = |i: usize| values.get(i).and_then(|o| o.as_deref()).unwrap_or("");
    let empty_to_none = |s: &str| (!s.is_empty()).then(|| s.to_owned());
    let unique_id = empty_to_none(get(13)).unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    Row {
        form_name: empty_to_none(get(0)),
        page_num: parse_int(get(1), 0),
        var_name: get(2).to_owned(),
        text: get(3).to_owned(),
        kind: get(4).to_owned(),
        annotation_text: get(5).to_owned(),
        annotation_text_domain: get(6).to_owned(),
        annotation_dotted: parse_bool(get(7)),
        x: parse_int(get(8), 0),
        y: parse_int(get(9), 0),
        width: parse_int(get(10), 0),
        line: parse_int(get(11), 1),
        form_outline: get(12).to_owned(),
        annotation_unique_id: unique_id,
        callout: Callout {
            callout_enabled: parse_bool(get(14)),
            callout_shape: get(15).to_owned(),
            callout_x: parse_double(get(16), 0.0),
            callout_y1: parse_double(get(17), 0.0),
            callout_y2: parse_double(get(18), 0.0),
            callout_arm_length: parse_double(get(19), 8.0),
            callout_width: parse_double(get(20), 40.0),
            callout_is_left: {
                let raw = get(21).trim();
                if raw.is_empty() { true } else { parse_bool(raw) }
            },
        },
        is_highlighted: values.len() > 22 && parse_bool(get(22)),
        is_selected: false,
    }
}

fn is_header_row(values: &[Option<String>]) -> bool {
    let mut matches = 0usize;
    for (i, &expected) in HEADERS.iter().enumerate() {
        if i >= values.len() {
            break;
        }
        let actual = values[i].as_deref().unwrap_or("").trim();
        if actual.eq_ignore_ascii_case(expected) {
            matches += 1;
        }
    }
    matches >= 3
}

fn is_empty_row(values: &[Option<String>]) -> bool {
    values.is_empty() || values.iter().all(|v| v.as_deref().is_none_or(str::is_empty))
}

fn parse_int(s: &str, default: i32) -> i32 {
    let t = s.trim();
    if let Ok(v) = t.parse::<i32>() {
        return v;
    }
    if let Ok(v) = t.parse::<f64>() {
        if v.is_finite() {
            return v.trunc() as i32;
        }
    }
    default
}

fn parse_double(s: &str, default: f64) -> f64 {
    let t = s.trim().replace(',', "");
    if let Ok(v) = t.parse::<f64>() {
        if v.is_finite() {
            return v;
        }
    }
    default
}

fn parse_bool(s: &str) -> bool {
    let t = s.trim();
    if t.eq_ignore_ascii_case("true") {
        return true;
    }
    if t.eq_ignore_ascii_case("false") {
        return false;
    }
    matches!(t, "1" | "是" | "是的" | "Y" | "y" | "YES" | "yes")
}

fn parse_column_index(cell_ref: &str) -> Option<usize> {
    let mut result = 0usize;
    let mut has_letters = false;
    for b in cell_ref.bytes() {
        if b.is_ascii_alphabetic() {
            has_letters = true;
            result = result * 26 + ((b.to_ascii_uppercase() - b'A') as usize + 1);
        } else {
            break;
        }
    }
    has_letters.then(|| result - 1)
}

fn normalize_package_path(target: &str) -> String {
    let mut stack: Vec<&str> = Vec::new();
    if !target.starts_with('/') {
        stack.push("xl");
    }
    for part in target.split(['/', '\\']) {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            stack.pop();
            continue;
        }
        stack.push(part);
    }
    stack.join("/")
}

fn local_name(name: &[u8]) -> &[u8] {
    match name.iter().rposition(|&b| b == b':') {
        Some(i) => &name[i + 1..],
        None => name,
    }
}

fn push_general_ref(out: &mut String, e: &quick_xml::events::BytesRef<'_>) {
    if let Ok(decoded) = e.decode() {
        if let Some(ch) = e.resolve_char_ref().ok().flatten() {
            out.push(ch);
            return;
        }
        let raw = format!("&{decoded};");
        if let Ok(u) = quick_xml::escape::unescape(&raw) {
            out.push_str(&u);
        } else {
            out.push_str(&raw);
        }
    }
}

fn attr_val(e: &BytesStart<'_>, key: &[u8]) -> Option<String> {
    e.attributes()
        .filter_map(Result::ok)
        .find(|a| a.key.as_ref() == key)
        .and_then(|a| a.normalized_value(quick_xml::XmlVersion::Implicit1_0).ok())
        .map(|s| s.into_owned())
}

fn attr_val_local(e: &BytesStart<'_>, key: &[u8]) -> Option<String> {
    e.attributes()
        .filter_map(Result::ok)
        .find(|a| local_name(a.key.as_ref()) == key)
        .and_then(|a| a.normalized_value(quick_xml::XmlVersion::Implicit1_0).ok())
        .map(|s| s.into_owned())
}

fn write_zip_xml<W: Write + std::io::Seek>(
    zip: &mut ZipWriter<W>,
    name: &str,
    opts: SimpleFileOptions,
    f: impl FnOnce(&mut Writer<Vec<u8>>) -> Result<(), String>,
) -> Result<(), String> {
    let mut writer = Writer::new(Vec::new());
    writer
        .write_event(Event::Decl(BytesDecl::new("1.0", Some("utf-8"), None)))
        .map_err(|e| format!("写入 XML 声明失败：{e}"))?;
    f(&mut writer)?;
    let bytes = writer.into_inner();
    zip.start_file(name, opts)
        .map_err(|e| format!("创建 ZIP 条目 {name} 失败：{e}"))?;
    zip.write_all(&bytes)
        .map_err(|e| format!("写入 ZIP 条目 {name} 失败：{e}"))?;
    Ok(())
}

fn write_empty(w: &mut Writer<Vec<u8>>, name: &str, attrs: &[(&str, &str)]) -> Result<(), String> {
    let mut elem = BytesStart::new(name);
    for &(k, v) in attrs {
        elem.push_attribute((k, v));
    }
    w.write_event(Event::Empty(elem))
        .map_err(|e| format!("写入 XML 元素 {name} 失败：{e}"))
}

fn write_content_types(w: &mut Writer<Vec<u8>>) -> Result<(), String> {
    let mut root = BytesStart::new("Types");
    root.push_attribute(("xmlns", CONTENT_TYPES_NS));
    w.write_event(Event::Start(root)).map_err(|e| e.to_string())?;
    write_empty(
        w,
        "Default",
        &[
            ("Extension", "rels"),
            ("ContentType", "application/vnd.openxmlformats-package.relationships+xml"),
        ],
    )?;
    write_empty(w, "Default", &[("Extension", "xml"), ("ContentType", "application/xml")])?;
    write_empty(
        w,
        "Override",
        &[
            ("PartName", "/xl/workbook.xml"),
            ("ContentType", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"),
        ],
    )?;
    write_empty(
        w,
        "Override",
        &[
            ("PartName", "/xl/worksheets/sheet1.xml"),
            ("ContentType", "application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"),
        ],
    )?;
    w.write_event(Event::End(BytesEnd::new("Types"))).map_err(|e| e.to_string())
}

fn write_package_rels(w: &mut Writer<Vec<u8>>) -> Result<(), String> {
    let mut root = BytesStart::new("Relationships");
    root.push_attribute(("xmlns", RELS_NS));
    w.write_event(Event::Start(root)).map_err(|e| e.to_string())?;
    write_empty(
        w,
        "Relationship",
        &[
            ("Id", "rId1"),
            ("Type", "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument"),
            ("Target", "xl/workbook.xml"),
        ],
    )?;
    w.write_event(Event::End(BytesEnd::new("Relationships"))).map_err(|e| e.to_string())
}

fn write_workbook(w: &mut Writer<Vec<u8>>) -> Result<(), String> {
    let mut root = BytesStart::new("workbook");
    root.push_attribute(("xmlns", MAIN_NS));
    root.push_attribute(("xmlns:r", DOC_RELS_NS));
    w.write_event(Event::Start(root)).map_err(|e| e.to_string())?;
    w.write_event(Event::Start(BytesStart::new("sheets"))).map_err(|e| e.to_string())?;
    write_empty(
        w,
        "sheet",
        &[("name", "Annotations"), ("sheetId", "1"), ("r:id", "rId1")],
    )?;
    w.write_event(Event::End(BytesEnd::new("sheets"))).map_err(|e| e.to_string())?;
    w.write_event(Event::End(BytesEnd::new("workbook"))).map_err(|e| e.to_string())
}

fn write_workbook_rels(w: &mut Writer<Vec<u8>>) -> Result<(), String> {
    let mut root = BytesStart::new("Relationships");
    root.push_attribute(("xmlns", RELS_NS));
    w.write_event(Event::Start(root)).map_err(|e| e.to_string())?;
    write_empty(
        w,
        "Relationship",
        &[
            ("Id", "rId1"),
            ("Type", "http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet"),
            ("Target", "worksheets/sheet1.xml"),
        ],
    )?;
    w.write_event(Event::End(BytesEnd::new("Relationships"))).map_err(|e| e.to_string())
}

fn write_worksheet(w: &mut Writer<Vec<u8>>, rows: &[Row]) -> Result<(), String> {
    let mut ws = BytesStart::new("worksheet");
    ws.push_attribute(("xmlns", MAIN_NS));
    w.write_event(Event::Start(ws)).map_err(|e| e.to_string())?;
    w.write_event(Event::Start(BytesStart::new("sheetData"))).map_err(|e| e.to_string())?;

    let mut hdr = BytesStart::new("row");
    hdr.push_attribute(("r", "1"));
    w.write_event(Event::Start(hdr)).map_err(|e| e.to_string())?;
    for (col, &label) in HEADERS.iter().enumerate() {
        write_inline_str(w, col, 1, label)?;
    }
    w.write_event(Event::End(BytesEnd::new("row"))).map_err(|e| e.to_string())?;

    for (idx, row) in rows.iter().enumerate() {
        let rnum = idx + 2;
        let rstr = rnum.to_string();
        let mut r_el = BytesStart::new("row");
        r_el.push_attribute(("r", rstr.as_str()));
        w.write_event(Event::Start(r_el)).map_err(|e| e.to_string())?;

        write_inline_str(w, 0, rnum, row.form_name.as_deref().unwrap_or(""))?;
        write_num(w, 1, rnum, &row.page_num.to_string())?;
        write_inline_str(w, 2, rnum, &row.var_name)?;
        write_inline_str(w, 3, rnum, &row.text)?;
        write_inline_str(w, 4, rnum, &row.kind)?;
        write_inline_str(w, 5, rnum, &row.annotation_text)?;
        write_inline_str(w, 6, rnum, &row.annotation_text_domain)?;
        write_bool(w, 7, rnum, row.annotation_dotted)?;
        write_num(w, 8, rnum, &row.x.to_string())?;
        write_num(w, 9, rnum, &row.y.to_string())?;
        write_num(w, 10, rnum, &row.width.to_string())?;
        write_num(w, 11, rnum, &row.line.to_string())?;
        write_inline_str(w, 12, rnum, &row.form_outline)?;
        write_inline_str(w, 13, rnum, &row.annotation_unique_id)?;
        write_bool(w, 14, rnum, row.callout.callout_enabled)?;
        write_inline_str(w, 15, rnum, &row.callout.callout_shape)?;
        write_double(w, 16, rnum, row.callout.callout_x)?;
        write_double(w, 17, rnum, row.callout.callout_y1)?;
        write_double(w, 18, rnum, row.callout.callout_y2)?;
        write_double(w, 19, rnum, row.callout.callout_arm_length)?;
        write_double(w, 20, rnum, row.callout.callout_width)?;
        write_bool(w, 21, rnum, row.callout.callout_is_left)?;
        write_bool(w, 22, rnum, row.is_highlighted)?;

        w.write_event(Event::End(BytesEnd::new("row"))).map_err(|e| e.to_string())?;
    }

    w.write_event(Event::End(BytesEnd::new("sheetData"))).map_err(|e| e.to_string())?;
    w.write_event(Event::End(BytesEnd::new("worksheet"))).map_err(|e| e.to_string())
}

fn write_inline_str(w: &mut Writer<Vec<u8>>, col: usize, row: usize, val: &str) -> Result<(), String> {
    let rref = cell_ref(col, row);
    let mut c = BytesStart::new("c");
    c.push_attribute(("r", rref.as_str()));
    c.push_attribute(("t", "inlineStr"));
    w.write_event(Event::Start(c)).map_err(|e| e.to_string())?;
    w.write_event(Event::Start(BytesStart::new("is"))).map_err(|e| e.to_string())?;
    let mut t = BytesStart::new("t");
    t.push_attribute(("xml:space", "preserve"));
    w.write_event(Event::Start(t)).map_err(|e| e.to_string())?;
    w.write_event(Event::Text(BytesText::new(val))).map_err(|e| e.to_string())?;
    w.write_event(Event::End(BytesEnd::new("t"))).map_err(|e| e.to_string())?;
    w.write_event(Event::End(BytesEnd::new("is"))).map_err(|e| e.to_string())?;
    w.write_event(Event::End(BytesEnd::new("c"))).map_err(|e| e.to_string())
}

fn write_num(w: &mut Writer<Vec<u8>>, col: usize, row: usize, val: &str) -> Result<(), String> {
    let rref = cell_ref(col, row);
    let mut c = BytesStart::new("c");
    c.push_attribute(("r", rref.as_str()));
    w.write_event(Event::Start(c)).map_err(|e| e.to_string())?;
    w.write_event(Event::Start(BytesStart::new("v"))).map_err(|e| e.to_string())?;
    w.write_event(Event::Text(BytesText::new(val))).map_err(|e| e.to_string())?;
    w.write_event(Event::End(BytesEnd::new("v"))).map_err(|e| e.to_string())?;
    w.write_event(Event::End(BytesEnd::new("c"))).map_err(|e| e.to_string())
}

fn write_double(w: &mut Writer<Vec<u8>>, col: usize, row: usize, val: f64) -> Result<(), String> {
    let safe = if val.is_finite() { val } else { 0.0 };
    write_num(w, col, row, &format!("{safe}"))
}

fn write_bool(w: &mut Writer<Vec<u8>>, col: usize, row: usize, val: bool) -> Result<(), String> {
    let rref = cell_ref(col, row);
    let mut c = BytesStart::new("c");
    c.push_attribute(("r", rref.as_str()));
    c.push_attribute(("t", "b"));
    w.write_event(Event::Start(c)).map_err(|e| e.to_string())?;
    w.write_event(Event::Start(BytesStart::new("v"))).map_err(|e| e.to_string())?;
    w.write_event(Event::Text(BytesText::new(if val { "1" } else { "0" }))).map_err(|e| e.to_string())?;
    w.write_event(Event::End(BytesEnd::new("v"))).map_err(|e| e.to_string())?;
    w.write_event(Event::End(BytesEnd::new("c"))).map_err(|e| e.to_string())
}

fn cell_ref(col: usize, row: usize) -> String {
    let mut v = col + 1;
    let mut letters = Vec::new();
    while v > 0 {
        v -= 1;
        letters.push((b'A' + (v % 26) as u8) as char);
        v /= 26;
    }
    letters.reverse();
    let mut s: String = letters.into_iter().collect();
    s.push_str(&row.to_string());
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn try_import_worksheet_ignores_stray_high_columns() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1" t="inlineStr"><is><t>Form名称</t></is></c>
      <c r="B1" t="inlineStr"><is><t>页码</t></is></c>
      <c r="C1" t="inlineStr"><is><t>变量名称</t></is></c>
      <c r="XFD1"/>
    </row>
    <row r="2">
      <c r="A2" t="inlineStr"><is><t>DM</t></is></c>
      <c r="B2"><v>3</v></c>
      <c r="C2" t="inlineStr"><is><t>SEX</t></is></c>
      <c r="XFD2" t="inlineStr"><is><t>stray</t></is></c>
    </row>
  </sheetData>
</worksheet>"#;
        let rows = try_import_worksheet(xml, &[]).unwrap().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].form_name.as_deref(), Some("DM"));
        assert_eq!(rows[0].page_num, 3);
        assert_eq!(rows[0].var_name, "SEX");
        assert!(rows[0].callout.callout_is_left);
    }

    #[test]
    fn parse_annotation_defaults_blank_callout_is_left_to_true() {
        let mut vals: Vec<Option<String>> = vec![None; 23];
        vals[21] = Some("   ".to_owned());
        assert!(parse_annotation(&vals).callout.callout_is_left);

        vals[21] = Some("FALSE".to_owned());
        assert!(!parse_annotation(&vals).callout.callout_is_left);

        vals[21] = Some("0".to_owned());
        assert!(!parse_annotation(&vals).callout.callout_is_left);

        vals[21] = Some("TRUE".to_owned());
        assert!(parse_annotation(&vals).callout.callout_is_left);

        vals[21] = None;
        assert!(parse_annotation(&vals).callout.callout_is_left);
    }
}
