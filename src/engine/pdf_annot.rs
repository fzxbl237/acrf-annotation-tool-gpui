use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::LazyLock;

use flate2::write::ZlibEncoder;
use flate2::Compression;
use lopdf::{Dictionary, Document, Object, ObjectId, Stream, StringFormat};
use regex::Regex;
use subsetter::{subset, GlyphRemapper};

use crate::model::{Annotation, Border, Horizontal, Vertical};

use super::resources::{font_bytes, font_face, FontFace};

pub fn load_free_text_annotations(pdf_bytes: &[u8]) -> Result<Vec<Annotation>, String> {
    let doc = Document::load_mem(pdf_bytes)
        .map_err(|e| format!("无法解析 PDF 注释结构：{e}"))?;
    let pages = doc.get_pages();
    let mut list = Vec::new();

    for (page_idx, (_page_num, page_id)) in pages.iter().enumerate() {
        let Ok(page_dict) = doc.get_dictionary(*page_id) else {
            continue;
        };
        let Ok(annots_obj) = page_dict.get(b"Annots") else {
            continue;
        };
        let Ok(annots_arr) = doc.dereference(annots_obj).and_then(|(_, o)| o.as_array()) else {
            continue;
        };
        for item in annots_arr {
            let Ok((_, obj)) = doc.dereference(item) else {
                continue;
            };
            let Ok(dict) = obj.as_dict() else {
                continue;
            };
            if !is_free_text(dict) {
                continue;
            }
            if dict_bool(&doc, dict, b"PdfViewerDomainAnnotation").unwrap_or(false) {
                continue;
            }
            let Some((x1, y1, x2, y2)) = dict_rect(&doc, dict, b"Rect") else {
                continue;
            };
            let (rx1, rx2) = (x1.min(x2), x1.max(x2));
            let (ry1, ry2) = (y1.min(y2), y1.max(y2));
            let mut m = Annotation::default();
            m.id = dict_string(&doc, dict, b"PdfViewerAnnotationId")
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
            m.page_index = page_idx;
            m.pdf_x = rx1;
            m.pdf_y = ry1;
            m.width = (rx2 - rx1).max(40.0);
            m.height = (ry2 - ry1).max(20.0);
            m.text = dict_string(&doc, dict, b"Contents").unwrap_or_default();
            m.callout.callout_enabled = dict_bool(&doc, dict, b"PdfViewerCalloutEnabled").unwrap_or(false);
            m.callout.callout_is_left = dict_bool(&doc, dict, b"PdfViewerCalloutIsLeft").unwrap_or(true);
            m.callout.callout_x = dict_real(&doc, dict, b"PdfViewerCalloutX").unwrap_or(0.0);
            m.callout.callout_y1 = dict_real(&doc, dict, b"PdfViewerCalloutY1").unwrap_or(0.0);
            m.callout.callout_y2 = dict_real(&doc, dict, b"PdfViewerCalloutY2").unwrap_or(0.0);
            m.callout.callout_arm_length = dict_real(&doc, dict, b"PdfViewerCalloutArmLength").unwrap_or(8.0);
            m.callout.callout_shape = dict_string(&doc, dict, b"PdfViewerCalloutShape").unwrap_or_default();
            m.callout.callout_width = dict_real(&doc, dict, b"PdfViewerCalloutWidth").unwrap_or(40.0);

            if let Some(da) = dict_string(&doc, dict, b"DA") {
                let (font, color_hex) = parse_da(&da);
                if let Some((font_res_name, sz)) = font {
                    if sz.is_finite() && sz > 0.0 {
                        m.font_size = sz;
                    }
                    m.font_family = resolve_loaded_font_family(&font_res_name).to_owned();
                    m.is_bold = if m.font_family.eq_ignore_ascii_case("Arial Unicode MS") {
                        false
                    } else {
                        is_bold_font_resource(&doc, dict, &font_res_name)
                    };
                }
                if let Some(hex) = color_hex {
                    m.font_color_hex = hex;
                }
            }

            if let Some(hex) = try_read_pdf_color(&doc, dict, b"C")
                .or_else(|| try_read_pdf_color(&doc, dict, b"IC"))
            {
                m.background_color_hex = hex;
            }
            m.border_style = read_border_style(&doc, dict);
            if let Some(align) = dict_string(&doc, dict, b"PdfViewerTextAlignment") {
                parse_alignment(&align, &mut m);
            }
            list.push(m);
        }
    }

    normalize_ids(&mut list);
    Ok(list)
}

fn normalize_ids(list: &mut [Annotation]) {
    let mut seen = HashSet::new();
    for a in list.iter_mut() {
        if a.id.trim().is_empty() || !seen.insert(a.id.clone()) {
            loop {
                let id = uuid::Uuid::new_v4().simple().to_string();
                if seen.insert(id.clone()) {
                    a.id = id;
                    break;
                }
            }
        }
    }
}

pub fn save_free_text_annotations(
    snapshot: &[u8],
    dst: &Path,
    annotations: &[Annotation],
) -> Result<(), String> {
    let mut doc = Document::load_mem(snapshot)
        .map_err(|e| format!("无法读取源 PDF：{e}"))?;
    let pages: Vec<ObjectId> = doc.get_pages().into_values().collect();

    // Remove existing FreeText and callout companion annotations.
    for &page_id in &pages {
        strip_managed_annotations(&mut doc, page_id);
    }

    // Build subsetted embedded font resources only for the faces referenced.
    let font_bundle = build_font_bundle(&mut doc, annotations)?;
    let dr_id = {
        let mut font_dict = Dictionary::new();
        for (res_name, info) in &font_bundle {
            font_dict.set(*res_name, Object::Reference(info.obj_id));
        }
        let mut dr = Dictionary::new();
        dr.set("Font", Object::Dictionary(font_dict));
        doc.add_object(Object::Dictionary(dr))
    };

    let mut by_page: BTreeMap<usize, Vec<&Annotation>> = BTreeMap::new();
    for a in annotations {
        if a.page_index < pages.len() {
            by_page.entry(a.page_index).or_default().push(a);
        }
    }

    for (page_idx, page_annots) in by_page {
        let page_id = pages[page_idx];
        let mut new_ids: Vec<ObjectId> = Vec::new();
        for m in page_annots {
            let face_key = face_key_for(m);
            let font_info = font_bundle.get(face_key);
            let ap_id = create_annotation_appearance(&mut doc, m, font_info);

            let mut a = Dictionary::new();
            a.set("Type", Object::Name(b"Annot".to_vec()));
            a.set("Subtype", Object::Name(b"FreeText".to_vec()));
            a.set("Contents", encode_pdf_string(&m.text));
            a.set("PdfViewerAnnotationId", encode_pdf_string(&m.id));
            a.set("PdfViewerCalloutEnabled", Object::Boolean(m.callout.callout_enabled));
            a.set("PdfViewerCalloutIsLeft", Object::Boolean(m.callout.callout_is_left));
            a.set("PdfViewerCalloutX", Object::Real(finite_or(m.callout.callout_x, 0.0)));
            a.set("PdfViewerCalloutY1", Object::Real(finite_or(m.callout.callout_y1, 0.0)));
            a.set("PdfViewerCalloutY2", Object::Real(finite_or(m.callout.callout_y2, 0.0)));
            a.set("PdfViewerCalloutArmLength", Object::Real(finite_or(m.callout.callout_arm_length, 8.0)));
            a.set("PdfViewerCalloutShape", encode_pdf_string(&m.callout.callout_shape));
            a.set("PdfViewerCalloutWidth", Object::Real(finite_or(m.callout.callout_width, 40.0)));
            if m.id.starts_with("__domain_") {
                a.set("PdfViewerDomainAnnotation", Object::Boolean(true));
            }
            let rx = finite_or(m.pdf_x, 0.0);
            let ry = finite_or(m.pdf_y, 0.0);
            let rw = finite_or(m.width, 1.0).max(1.0);
            let rh = finite_or(m.height, 1.0).max(1.0);
            a.set(
                "Rect",
                Object::Array(vec![
                    Object::Real(rx),
                    Object::Real(ry),
                    Object::Real(rx + rw),
                    Object::Real(ry + rh),
                ]),
            );
            let (fr, fg, fb) = parse_color(&m.font_color_hex).unwrap_or((0, 0, 0));
            let da = format!(
                "/{face_key} {} Tf {} {} {} rg",
                fmt_num(m.font_size),
                fmt_num(f64::from(fr) / 255.0),
                fmt_num(f64::from(fg) / 255.0),
                fmt_num(f64::from(fb) / 255.0)
            );
            a.set("DA", encode_pdf_string(&da));
            a.set("DR", Object::Reference(dr_id));
            a.set("DS", encode_pdf_string(&create_default_style(m)));
            a.set("RC", encode_pdf_string(&create_rich_text(m)));
            a.set("AP", Object::Dictionary(dict_with_n(ap_id)));
            let (br, bg, bb) = parse_color(&m.background_color_hex).unwrap_or((135, 206, 235));
            a.set(
                "C",
                Object::Array(vec![
                    Object::Real(f64::from(br) / 255.0),
                    Object::Real(f64::from(bg) / 255.0),
                    Object::Real(f64::from(bb) / 255.0),
                ]),
            );
            write_border_style(&mut a, m.border_style);
            a.set("F", Object::Integer(4));
            a.set("P", Object::Reference(page_id));
            a.set(
                "PdfViewerTextAlignment",
                encode_pdf_string(&format!(
                    "{:?},{:?}",
                    m.horizontal_text_alignment, m.vertical_text_alignment
                )),
            );
            let annot_id = doc.add_object(Object::Dictionary(a));
            new_ids.push(annot_id);

            if m.callout.callout_enabled {
                let comp_id = create_callout_companion(&mut doc, page_id, m);
                new_ids.push(comp_id);
            }
        }
        append_page_annots(&mut doc, page_id, &new_ids);
    }

    write_pdf_atomic(&mut doc, dst)
}

pub fn save_free_text_annotations_flattened(
    snapshot: &[u8],
    dst: &Path,
    annotations: &[Annotation],
) -> Result<(), String> {
    let mut doc = Document::load_mem(snapshot)
        .map_err(|e| format!("无法读取源 PDF：{e}"))?;
    let pages: Vec<ObjectId> = doc.get_pages().into_values().collect();

    let font_bundle = build_font_bundle(&mut doc, annotations)?;

    let mut by_page: BTreeMap<usize, Vec<&Annotation>> = BTreeMap::new();
    for a in annotations {
        if a.page_index < pages.len() {
            by_page.entry(a.page_index).or_default().push(a);
        }
    }

    for (page_idx, page_annots) in by_page {
        let page_id = pages[page_idx];
        let mut needed_keys = BTreeSet::new();
        let mut ops = String::new();
        for m in page_annots {
            let key = face_key_for(m);
            if let Some(info) = font_bundle.get(key) {
                let res_alias = format!("Acrf{}_{key}", info.subset_tag);
                needed_keys.insert((res_alias.clone(), info.obj_id));
                ops.push_str(&render_annotation_ops(m, m.pdf_x, m.pdf_y, Some((&res_alias, info))));
            } else {
                ops.push_str(&render_annotation_ops(m, m.pdf_x, m.pdf_y, None));
            }
            ops.push_str(&render_callout_ops(m, 0.0, 0.0));
        }

        // Register embedded fonts in the page's /Resources /Font dictionary.
        ensure_page_fonts(&mut doc, page_id, &needed_keys);

        // Wrap existing content in q ... Q so original graphics transforms cannot distort our overlay.
        let q_id = doc.add_object(Object::Stream(Stream::new(Dictionary::new(), b"q\n".to_vec())));
        let mut overlay_bytes = b"\nQ\n".to_vec();
        overlay_bytes.extend_from_slice(ops.as_bytes());
        let overlay_stream = compress_stream(Dictionary::new(), &overlay_bytes);
        let overlay_id = doc.add_object(Object::Stream(overlay_stream));

        let existing = doc.get_page_contents(page_id);
        let mut new_contents = Vec::with_capacity(existing.len() + 2);
        new_contents.push(Object::Reference(q_id));
        for cid in existing {
            new_contents.push(Object::Reference(cid));
        }
        new_contents.push(Object::Reference(overlay_id));
        if let Ok(page_dict) = doc.get_dictionary_mut(page_id) {
            page_dict.set("Contents", Object::Array(new_contents));
        }
    }

    for &page_id in &pages {
        strip_managed_annotations(&mut doc, page_id);
    }

    write_pdf_atomic(&mut doc, dst)
}

fn write_pdf_atomic(doc: &mut Document, dst: &Path) -> Result<(), String> {
    doc.prune_objects();
    let full = if dst.is_absolute() {
        dst.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| format!("获取当前目录失败：{e}"))?
            .join(dst)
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
        let file = File::create(&tmp).map_err(|e| format!("创建临时 PDF 失败：{e}"))?;
        let mut writer = BufWriter::new(file);
        doc.save_to(&mut writer)
            .map_err(|e| format!("序列化 PDF 失败：{e}"))?;
        writer
            .flush()
            .map_err(|e| format!("刷新临时 PDF 失败：{e}"))?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    let written_len = fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
    if written_len == 0 {
        let _ = fs::remove_file(&tmp);
        return Err("保存 PDF 失败：输出内容为空。".to_owned());
    }
    if let Err(err) = fs::rename(&tmp, &full) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("保存 PDF 失败：{err}"));
    }
    Ok(())
}

// ---- Font Subsetting & CIDFontType2 Embedding -----------------------------

struct EmbeddedFont {
    obj_id: ObjectId,
    subset_tag: String,
    char_to_gid: HashMap<char, u16>,
    char_widths: HashMap<char, f64>,
}

impl EmbeddedFont {
    fn char_width_em(&self, c: char) -> f64 {
        self.char_widths
            .get(&c)
            .copied()
            .unwrap_or_else(|| if c.is_ascii() { 0.56 } else { 1.0 })
    }

    fn encode_hex_gids(&self, text: &str) -> String {
        let mut out = String::with_capacity(text.len() * 4);
        for c in text.chars() {
            let gid = self.char_to_gid.get(&c).copied().unwrap_or(0);
            out.push_str(&format!("{gid:04X}"));
        }
        out
    }
}

fn needs_unicode(text: &str) -> bool {
    text.chars().any(|c| (c as u32) > 127)
}

fn face_key_for(m: &Annotation) -> &'static str {
    if needs_unicode(&m.text) {
        "ArialUnicode"
    } else if m.is_bold {
        "ArialBold"
    } else {
        "Arial"
    }
}

fn face_enum_for_key(key: &str) -> FontFace {
    match key {
        "ArialUnicode" => FontFace::Unicode,
        "ArialBold" => FontFace::Bold,
        _ => FontFace::Regular,
    }
}

fn build_font_bundle(
    doc: &mut Document,
    annotations: &[Annotation],
) -> Result<HashMap<&'static str, EmbeddedFont>, String> {
    let mut used: HashMap<&'static str, BTreeSet<char>> = HashMap::new();
    for m in annotations {
        let key = face_key_for(m);
        let set = used.entry(key).or_default();
        set.insert(' ');
        for c in m.text.chars() {
            if c != '\r' && c != '\n' {
                set.insert(c);
            }
        }
    }

    let mut bundle = HashMap::new();
    for (key, chars) in used {
        let face_enum = face_enum_for_key(key);
        let Some(raw) = font_bytes(face_enum) else {
            return Err(format!(
                "找不到 PDF 导出字体 {}，请检查 resources/Fonts 目录。",
                face_enum.file_name()
            ));
        };
        let font = embed_subset_type0_font(doc, key, face_enum, raw, &chars)?;
        bundle.insert(key, font);
    }
    Ok(bundle)
}

fn subset_tag_for(base_name: &str, chars: &BTreeSet<char>) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in base_name.bytes() {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    for &c in chars {
        for b in (c as u32).to_le_bytes() {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    }
    let mut tag = String::with_capacity(6);
    for _ in 0..6 {
        tag.push((b'A' + (hash % 26) as u8) as char);
        hash /= 26;
    }
    tag
}

fn compact_w_array(gid_widths: &BTreeMap<u16, i64>) -> Vec<Object> {
    let mut w_arr = Vec::new();
    let mut iter = gid_widths.iter();
    let Some((&first_gid, &first_w)) = iter.next() else {
        return w_arr;
    };
    let mut run_start = first_gid;
    let mut run_prev = first_gid;
    let mut run_widths = vec![Object::Integer(first_w)];
    for (&gid, &w) in iter {
        if gid == run_prev + 1 {
            run_widths.push(Object::Integer(w));
            run_prev = gid;
        } else {
            w_arr.push(Object::Integer(i64::from(run_start)));
            w_arr.push(Object::Array(std::mem::take(&mut run_widths)));
            run_start = gid;
            run_prev = gid;
            run_widths.push(Object::Integer(w));
        }
    }
    w_arr.push(Object::Integer(i64::from(run_start)));
    w_arr.push(Object::Array(run_widths));
    w_arr
}

fn embed_subset_type0_font(
    doc: &mut Document,
    base_name: &str,
    face_enum: FontFace,
    raw: &'static [u8],
    chars: &BTreeSet<char>,
) -> Result<EmbeddedFont, String> {
    let parsed = font_face(face_enum).ok_or_else(|| format!("解析字体 {base_name} 失败"))?;
    let units_per_em = parsed.units_per_em();
    let scale = 1000.0 / f64::from(units_per_em.max(1));

    let ascender = (f64::from(parsed.ascender()) * scale).round() as i64;
    let descender = (f64::from(parsed.descender()) * scale).round() as i64;
    let cap_height = parsed
        .capital_height()
        .map(|v| (f64::from(v) * scale).round() as i64)
        .unwrap_or(ascender);
    let bb = parsed.global_bounding_box();
    let bbox = vec![
        Object::Integer((f64::from(bb.x_min) * scale).round() as i64),
        Object::Integer((f64::from(bb.y_min) * scale).round() as i64),
        Object::Integer((f64::from(bb.x_max) * scale).round() as i64),
        Object::Integer((f64::from(bb.y_max) * scale).round() as i64),
    ];

    // Keep .notdef at GID 0!
    let mut remapper = GlyphRemapper::new();
    remapper.remap(0);
    let mut char_to_old_gid = BTreeMap::new();
    for &c in chars {
        if let Some(old_gid) = parsed.glyph_index(c) {
            remapper.remap(old_gid.0);
            char_to_old_gid.insert(c, old_gid.0);
        }
    }

    let sub_bytes = subset(raw, 0, &remapper)
        .map_err(|e| format!("字体子集化 {base_name} 失败：{e:?}"))?;

    let mut char_to_gid = HashMap::new();
    let mut char_widths = HashMap::new();
    let mut gid_to_char: BTreeMap<u16, char> = BTreeMap::new();
    let mut gid_widths: BTreeMap<u16, i64> = BTreeMap::new();
    let em_denom = f64::from(units_per_em.max(1));
    for (c, old_gid) in char_to_old_gid {
        if let Some(new_gid) = remapper.get(old_gid) {
            char_to_gid.insert(c, new_gid);
            gid_to_char.entry(new_gid).or_insert(c);
            let adv = parsed
                .glyph_hor_advance(ttf_parser::GlyphId(old_gid))
                .unwrap_or(units_per_em / 2);
            char_widths.insert(c, f64::from(adv) / em_denom);
            gid_widths.insert(new_gid, (f64::from(adv) * scale).round() as i64);
        }
    }

    // 1. FontFile2 stream
    let mut ff_dict = Dictionary::new();
    ff_dict.set("Length1", Object::Integer(sub_bytes.len() as i64));
    let ff_id = doc.add_object(Object::Stream(compress_stream(ff_dict, &sub_bytes)));

    // 2. FontDescriptor
    let subset_tag = subset_tag_for(base_name, chars);
    let ps_name = format!("{subset_tag}+{base_name}");
    let mut fd = Dictionary::new();
    fd.set("Type", Object::Name(b"FontDescriptor".to_vec()));
    fd.set("FontName", Object::Name(ps_name.as_bytes().to_vec()));
    fd.set("Flags", Object::Integer(if base_name == "ArialBold" { 262_176 } else { 32 }));
    fd.set("FontBBox", Object::Array(bbox));
    fd.set("ItalicAngle", Object::Integer(0));
    fd.set("Ascent", Object::Integer(ascender));
    fd.set("Descent", Object::Integer(descender));
    fd.set("CapHeight", Object::Integer(cap_height));
    fd.set("StemV", Object::Integer(if base_name == "ArialBold" { 140 } else { 80 }));
    fd.set("FontFile2", Object::Reference(ff_id));
    let fd_id = doc.add_object(Object::Dictionary(fd));

    // 3. /W widths array (compacted contiguous ranges)
    let w_arr = compact_w_array(&gid_widths);

    // 4. CIDFontType2
    let mut sys_info = Dictionary::new();
    sys_info.set("Registry", Object::String(b"Adobe".to_vec(), StringFormat::Literal));
    sys_info.set("Ordering", Object::String(b"Identity".to_vec(), StringFormat::Literal));
    sys_info.set("Supplement", Object::Integer(0));

    let mut cid = Dictionary::new();
    cid.set("Type", Object::Name(b"Font".to_vec()));
    cid.set("Subtype", Object::Name(b"CIDFontType2".to_vec()));
    cid.set("BaseFont", Object::Name(ps_name.as_bytes().to_vec()));
    cid.set("CIDSystemInfo", Object::Dictionary(sys_info));
    cid.set("FontDescriptor", Object::Reference(fd_id));
    cid.set("DW", Object::Integer(1000));
    cid.set("W", Object::Array(w_arr));
    cid.set("CIDToGIDMap", Object::Name(b"Identity".to_vec()));
    let cid_id = doc.add_object(Object::Dictionary(cid));

    // 5. ToUnicode CMap
    let tounicode = build_to_unicode_cmap(&gid_to_char);
    let tu_id = doc.add_object(Object::Stream(compress_stream(Dictionary::new(), tounicode.as_bytes())));

    // 6. Type0 Font
    let mut type0 = Dictionary::new();
    type0.set("Type", Object::Name(b"Font".to_vec()));
    type0.set("Subtype", Object::Name(b"Type0".to_vec()));
    type0.set("BaseFont", Object::Name(ps_name.as_bytes().to_vec()));
    type0.set("Encoding", Object::Name(b"Identity-H".to_vec()));
    type0.set("DescendantFonts", Object::Array(vec![Object::Reference(cid_id)]));
    type0.set("ToUnicode", Object::Reference(tu_id));
    let obj_id = doc.add_object(Object::Dictionary(type0));

    Ok(EmbeddedFont {
        obj_id,
        subset_tag,
        char_to_gid,
        char_widths,
    })
}

fn build_to_unicode_cmap(gid_to_char: &BTreeMap<u16, char>) -> String {
    let mut s = String::from(
        "/CIDInit /ProcSet findresource begin\n\
         12 dict begin\n\
         begincmap\n\
         /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
         /CMapName /Adobe-Identity-UCS def\n\
         /CMapType 2 def\n\
         1 begincodespacerange\n\
         <0000> <FFFF>\n\
         endcodespacerange\n",
    );
    let entries: Vec<(u16, char)> = gid_to_char.iter().map(|(&g, &c)| (g, c)).collect();
    for chunk in entries.chunks(100) {
        s.push_str(&format!("{} beginbfchar\n", chunk.len()));
        for &(gid, c) in chunk {
            let mut u16_buf = [0u16; 2];
            let units = c.encode_utf16(&mut u16_buf);
            let hex: String = units.iter().map(|u| format!("{u:04X}")).collect();
            s.push_str(&format!("<{gid:04X}> <{hex}>\n"));
        }
        s.push_str("endbfchar\n");
    }
    s.push_str(
        "endcmap\n\
         CMapName currentdict /CMap defineresource pop\n\
         end\n\
         end\n",
    );
    s
}

// ---- Appearance & Callout Streams -----------------------------------------

fn create_annotation_appearance(
    doc: &mut Document,
    m: &Annotation,
    font: Option<&EmbeddedFont>,
) -> ObjectId {
    let w = m.width.max(1.0);
    let h = m.height.max(1.0);
    let res_alias = format!("F{}", face_key_for(m));
    let ops = render_annotation_ops(m, 0.0, 0.0, font.map(|f| (res_alias.as_str(), f)));
    let mut dict = Dictionary::new();
    dict.set("Type", Object::Name(b"XObject".to_vec()));
    dict.set("Subtype", Object::Name(b"Form".to_vec()));
    dict.set("FormType", Object::Integer(1));
    dict.set(
        "BBox",
        Object::Array(vec![
            Object::Real(0.0),
            Object::Real(0.0),
            Object::Real(w),
            Object::Real(h),
        ]),
    );
    let mut resources = Dictionary::new();
    if let Some(f) = font {
        let mut fonts = Dictionary::new();
        fonts.set(res_alias.as_str(), Object::Reference(f.obj_id));
        resources.set("Font", Object::Dictionary(fonts));
    }
    dict.set("Resources", Object::Dictionary(resources));
    doc.add_object(Object::Stream(compress_stream(dict, ops.as_bytes())))
}

fn render_annotation_ops(
    m: &Annotation,
    x: f64,
    y: f64,
    font_entry: Option<(&str, &EmbeddedFont)>,
) -> String {
    let w = m.width.max(1.0);
    let h = m.height.max(1.0);
    let (br, bg, bb) = parse_color(&m.background_color_hex).unwrap_or((135, 206, 235));
    let (fr, fg, fb) = parse_color(&m.font_color_hex).unwrap_or((0, 0, 0));
    let mut s = String::new();
    s.push_str("q\n");
    // Background fill
    s.push_str(&format!(
        "{} {} {} rg\n{} {} {} {} re f\n",
        fmt_num(f64::from(br) / 255.0),
        fmt_num(f64::from(bg) / 255.0),
        fmt_num(f64::from(bb) / 255.0),
        fmt_num(x),
        fmt_num(y),
        fmt_num(w),
        fmt_num(h)
    ));
    // Border stroke (1 pt)
    s.push_str("0 0 0 RG 1 w\n");
    if m.border_style == Border::Dashed {
        s.push_str("[3 3] 0 d\n");
    }
    s.push_str(&format!(
        "{} {} {} {} re S\n",
        fmt_num(x + 0.5),
        fmt_num(y + 0.5),
        fmt_num((w - 1.0).max(0.0)),
        fmt_num((h - 1.0).max(0.0))
    ));
    if m.border_style == Border::Dashed {
        s.push_str("[] 0 d\n");
    }

    if let Some((font_res, font)) = font_entry {
        let padding = 2.0;
        let rx = x + padding;
        let ry = y + padding;
        let rw = (w - padding * 2.0).max(0.0);
        let rh = (h - padding * 2.0).max(0.0);
        let font_size = m.font_size.max(1.0);
        let lines = wrap_text(&m.text, font, font_size, rw);
        if !lines.is_empty() && rw > 0.0 && rh > 0.0 {
            let line_h = font_size * 1.2;
            let content_h = line_h * lines.len() as f64;
            let first_top = match m.vertical_text_alignment {
                Vertical::Center => ry + rh - (rh - content_h) * 0.5,
                Vertical::Bottom => ry + content_h,
                Vertical::Top => ry + rh,
            };
            s.push_str(&format!("{} {} {} {} re W n\n", fmt_num(rx), fmt_num(ry), fmt_num(rw), fmt_num(rh)));
            s.push_str(&format!(
                "{} {} {} rg\n",
                fmt_num(f64::from(fr) / 255.0),
                fmt_num(f64::from(fg) / 255.0),
                fmt_num(f64::from(fb) / 255.0)
            ));
            for (idx, (line, line_w)) in lines.iter().enumerate() {
                if line.is_empty() {
                    continue;
                }
                let tx = match m.horizontal_text_alignment {
                    Horizontal::Center => rx + (rw - line_w) * 0.5,
                    Horizontal::Right => rx + rw - line_w,
                    Horizontal::Left => rx,
                };
                let ty = first_top - (idx as f64) * line_h - font_size * 0.92;
                let hex = font.encode_hex_gids(line);
                s.push_str(&format!(
                    "BT /{font_res} {} Tf {} {} Td <{hex}> Tj ET\n",
                    fmt_num(font_size),
                    fmt_num(tx),
                    fmt_num(ty)
                ));
            }
        }
    }
    s.push_str("Q\n");
    s
}

fn wrap_text(text: &str, font: &EmbeddedFont, font_size: f64, max_width: f64) -> Vec<(String, f64)> {
    let mut lines: Vec<(String, f64)> = Vec::new();
    if text.is_empty() {
        return lines;
    }
    let space_w = font.char_width_em(' ') * font_size;
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    for para in normalized.split('\n') {
        if para.is_empty() {
            lines.push((String::new(), 0.0));
            continue;
        }
        let mut cur = String::new();
        let mut cur_w = 0.0_f64;
        for word in para.split_whitespace() {
            let word_w: f64 = word.chars().map(|c| font.char_width_em(c) * font_size).sum();
            let needed = if cur.is_empty() { word_w } else { cur_w + space_w + word_w };
            if needed <= max_width {
                if !cur.is_empty() {
                    cur.push(' ');
                    cur_w += space_w;
                }
                cur.push_str(word);
                cur_w += word_w;
                continue;
            }
            if !cur.is_empty() {
                lines.push((std::mem::take(&mut cur), cur_w));
                cur_w = 0.0;
            }
            // Single-pass break for long words / CJK text without spaces.
            let mut seg_start = 0usize;
            let mut seg_w = 0.0_f64;
            for (byte_idx, ch) in word.char_indices() {
                let cw = font.char_width_em(ch) * font_size;
                if byte_idx > seg_start && seg_w + cw > max_width {
                    lines.push((word[seg_start..byte_idx].to_owned(), seg_w));
                    seg_start = byte_idx;
                    seg_w = cw;
                } else {
                    seg_w += cw;
                }
            }
            if seg_start < word.len() {
                cur.push_str(&word[seg_start..]);
                cur_w = seg_w;
            }
        }
        lines.push((cur, cur_w));
    }
    lines
}

fn create_callout_companion(doc: &mut Document, page_id: ObjectId, m: &Annotation) -> ObjectId {
    let (start, anchor, tail) = m.callout_geometry();
    let mut pts = tail.clone();
    pts.push(start);
    pts.push(anchor);
    let min_x = finite_or(pts.iter().map(|p| p[0]).fold(f64::INFINITY, f64::min) - 1.0, 0.0);
    let min_y = finite_or(pts.iter().map(|p| p[1]).fold(f64::INFINITY, f64::min) - 1.0, 0.0);
    let max_x = finite_or(pts.iter().map(|p| p[0]).fold(f64::NEG_INFINITY, f64::max) + 1.0, min_x + 1.0);
    let max_y = finite_or(pts.iter().map(|p| p[1]).fold(f64::NEG_INFINITY, f64::max) + 1.0, min_y + 1.0);

    let ops = render_callout_ops(m, min_x, min_y);
    let mut ap_dict = Dictionary::new();
    ap_dict.set("Type", Object::Name(b"XObject".to_vec()));
    ap_dict.set("Subtype", Object::Name(b"Form".to_vec()));
    ap_dict.set("FormType", Object::Integer(1));
    ap_dict.set(
        "BBox",
        Object::Array(vec![
            Object::Real(0.0),
            Object::Real(0.0),
            Object::Real(finite_or(max_x - min_x, 1.0).max(1.0)),
            Object::Real(finite_or(max_y - min_y, 1.0).max(1.0)),
        ]),
    );
    let ap_id = doc.add_object(Object::Stream(compress_stream(ap_dict, ops.as_bytes())));

    let mut comp = Dictionary::new();
    comp.set("Type", Object::Name(b"Annot".to_vec()));
    comp.set("Subtype", Object::Name(b"PolyLine".to_vec()));
    comp.set("PdfViewerCalloutOwner", encode_pdf_string(&m.id));
    comp.set("F", Object::Integer(4));
    comp.set("P", Object::Reference(page_id));
    comp.set(
        "Rect",
        Object::Array(vec![
            Object::Real(min_x),
            Object::Real(min_y),
            Object::Real(max_x),
            Object::Real(max_y),
        ]),
    );
    comp.set(
        "C",
        Object::Array(vec![Object::Real(1.0), Object::Real(0.0), Object::Real(0.0)]),
    );
    let mut bs = Dictionary::new();
    bs.set("W", Object::Real(1.0));
    bs.set("S", Object::Name(b"S".to_vec()));
    comp.set("BS", Object::Dictionary(bs));
    let mut verts = Vec::with_capacity(tail.len() * 2);
    for p in tail {
        verts.push(Object::Real(finite_or(p[0], 0.0)));
        verts.push(Object::Real(finite_or(p[1], 0.0)));
    }
    comp.set("Vertices", Object::Array(verts));
    comp.set("AP", Object::Dictionary(dict_with_n(ap_id)));
    doc.add_object(Object::Dictionary(comp))
}

fn render_callout_ops(m: &Annotation, origin_x: f64, origin_y: f64) -> String {
    if !m.callout.callout_enabled {
        return String::new();
    }
    let (start, anchor, tail) = m.callout_geometry();
    let mut s = String::from("q\n1 0 0 RG 1 w\n");
    s.push_str(&format!(
        "{} {} m {} {} l S\n",
        fmt_num(start[0] - origin_x),
        fmt_num(start[1] - origin_y),
        fmt_num(anchor[0] - origin_x),
        fmt_num(anchor[1] - origin_y)
    ));
    if let Some((&first, rest)) = tail.split_first() {
        s.push_str(&format!("{} {} m\n", fmt_num(first[0] - origin_x), fmt_num(first[1] - origin_y)));
        for &p in rest {
            s.push_str(&format!("{} {} l\n", fmt_num(p[0] - origin_x), fmt_num(p[1] - origin_y)));
        }
        s.push_str("S\n");
    }
    s.push_str("Q\n");
    s
}

// ---- Low-level PDF Dictionary Helpers -------------------------------------

fn strip_managed_annotations(doc: &mut Document, page_id: ObjectId) {
    let should_strip_inline = |item: &Object| -> bool {
        matches!(item, Object::Dictionary(d) if is_free_text(d) || is_callout_companion(d))
    };
    let (remove_refs, has_inline): (HashSet<ObjectId>, bool) = doc
        .get_dictionary(page_id)
        .ok()
        .and_then(|d| d.get(b"Annots").ok())
        .and_then(|o| doc.dereference(o).ok())
        .and_then(|(_, o)| o.as_array().ok())
        .map(|arr| {
            let mut refs = HashSet::new();
            let mut inline = false;
            for item in arr {
                if let Ok(id) = item.as_reference() {
                    if doc
                        .get_dictionary(id)
                        .ok()
                        .is_some_and(|d| is_free_text(d) || is_callout_companion(d))
                    {
                        refs.insert(id);
                    }
                } else if should_strip_inline(item) {
                    inline = true;
                }
            }
            (refs, inline)
        })
        .unwrap_or_default();
    if remove_refs.is_empty() && !has_inline {
        return;
    }
    let annots_ref = doc
        .get_dictionary(page_id)
        .ok()
        .and_then(|d| d.get(b"Annots").ok())
        .and_then(|o| o.as_reference().ok());
    if let Some(arr_id) = annots_ref {
        if let Ok(Object::Array(arr)) = doc.get_object_mut(arr_id) {
            arr.retain(|item| {
                if let Ok(id) = item.as_reference() {
                    !remove_refs.contains(&id)
                } else {
                    !should_strip_inline(item)
                }
            });
        }
    } else if let Ok(page_dict) = doc.get_dictionary_mut(page_id) {
        if let Ok(Object::Array(arr)) = page_dict.get_mut(b"Annots") {
            arr.retain(|item| {
                if let Ok(id) = item.as_reference() {
                    !remove_refs.contains(&id)
                } else {
                    !should_strip_inline(item)
                }
            });
        }
    }
}

fn append_page_annots(doc: &mut Document, page_id: ObjectId, new_ids: &[ObjectId]) {
    if new_ids.is_empty() {
        return;
    }
    let annots_ref = doc
        .get_dictionary(page_id)
        .ok()
        .and_then(|d| d.get(b"Annots").ok())
        .and_then(|o| o.as_reference().ok());
    if let Some(arr_id) = annots_ref {
        if let Ok(Object::Array(arr)) = doc.get_object_mut(arr_id) {
            for &id in new_ids {
                arr.push(Object::Reference(id));
            }
            return;
        }
    }
    if let Ok(page_dict) = doc.get_dictionary_mut(page_id) {
        if let Ok(Object::Array(arr)) = page_dict.get_mut(b"Annots") {
            for &id in new_ids {
                arr.push(Object::Reference(id));
            }
        } else {
            page_dict.set(
                "Annots",
                Object::Array(new_ids.iter().map(|&id| Object::Reference(id)).collect()),
            );
        }
    }
}

fn ensure_page_fonts(doc: &mut Document, page_id: ObjectId, fonts: &BTreeSet<(String, ObjectId)>) {
    if fonts.is_empty() {
        return;
    }
    let mut res_dict = Dictionary::new();
    let mut font_dict = Dictionary::new();
    if let Ok((page_res, ancestor_ids)) = doc.get_page_resources(page_id) {
        let mut layers: Vec<Dictionary> = Vec::new();
        for res_id in ancestor_ids.into_iter().rev() {
            if let Ok(d) = doc.get_dictionary(res_id) {
                layers.push(d.clone());
            }
        }
        if let Some(d) = page_res {
            layers.push(d.clone());
        }
        for layer in layers {
            for (k, v) in layer.iter() {
                if k == b"Font" {
                    if let Ok((_, Object::Dictionary(fd))) = doc.dereference(v) {
                        for (fk, fv) in fd.iter() {
                            font_dict.set(fk.clone(), fv.clone());
                        }
                    }
                } else {
                    res_dict.set(k.clone(), v.clone());
                }
            }
        }
    }
    for (name, id) in fonts {
        font_dict.set(name.as_str(), Object::Reference(*id));
    }
    let font_dict_id = doc.add_object(Object::Dictionary(font_dict));
    res_dict.set("Font", Object::Reference(font_dict_id));
    if let Ok(page_dict) = doc.get_dictionary_mut(page_id) {
        page_dict.set("Resources", Object::Dictionary(res_dict));
    }
}

fn compress_stream(mut dict: Dictionary, raw: &[u8]) -> Stream {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    if encoder.write_all(raw).is_ok() {
        if let Ok(compressed) = encoder.finish() {
            dict.set("Filter", Object::Name(b"FlateDecode".to_vec()));
            return Stream::new(dict, compressed);
        }
    }
    Stream::new(dict, raw.to_vec())
}

fn dict_with_n(id: ObjectId) -> Dictionary {
    let mut d = Dictionary::new();
    d.set("N", Object::Reference(id));
    d
}

fn is_free_text(d: &Dictionary) -> bool {
    d.get(b"Subtype")
        .ok()
        .and_then(|o| o.as_name().ok())
        .is_some_and(|n| n.eq_ignore_ascii_case(b"FreeText"))
}

fn is_callout_companion(d: &Dictionary) -> bool {
    d.get(b"Subtype")
        .ok()
        .and_then(|o| o.as_name().ok())
        .is_some_and(|n| n.eq_ignore_ascii_case(b"PolyLine"))
        && d.has(b"PdfViewerCalloutOwner")
}

#[inline]
fn finite_or(v: f64, fallback: f64) -> f64 {
    if v.is_finite() { v } else { fallback }
}

fn parse_da(da: &str) -> (Option<(String, f64)>, Option<String>) {
    static FONT_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"/([^\s/<>()\[\]]+)\s+([-+]?\d*\.?\d+)\s+Tf").unwrap()
    });
    static RGB_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"([-+]?\d*\.?\d+)\s+([-+]?\d*\.?\d+)\s+([-+]?\d*\.?\d+)\s+rg").unwrap()
    });
    static GRAY_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"([-+]?\d*\.?\d+)\s+g\b").unwrap()
    });

    let font = FONT_RE.captures(da).and_then(|caps| {
        let name = caps[1].to_owned();
        let sz = caps[2].parse::<f64>().ok()?;
        Some((name, sz))
    });
    let to_byte = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    let color = if let Some(caps) = RGB_RE.captures(da) {
        if let (Ok(r), Ok(g), Ok(b)) = (
            caps[1].parse::<f64>(),
            caps[2].parse::<f64>(),
            caps[3].parse::<f64>(),
        ) {
            Some(format!("#{:02X}{:02X}{:02X}", to_byte(r), to_byte(g), to_byte(b)))
        } else {
            None
        }
    } else if let Some(caps) = GRAY_RE.captures(da) {
        caps[1].parse::<f64>().ok().map(|v| {
            let b = to_byte(v);
            format!("#{b:02X}{b:02X}{b:02X}")
        })
    } else {
        None
    };
    (font, color)
}

fn dict_bool(doc: &Document, d: &Dictionary, key: &[u8]) -> Option<bool> {
    let obj = d.get(key).ok()?;
    let (_, resolved) = doc.dereference(obj).ok()?;
    resolved.as_bool().ok()
}

fn obj_real(doc: &Document, obj: &Object) -> Option<f64> {
    let (_, resolved) = doc.dereference(obj).ok()?;
    match resolved {
        Object::Real(v) => Some(f64::from(*v)),
        Object::Integer(v) => Some(*v as f64),
        _ => None,
    }
}

fn dict_real(doc: &Document, d: &Dictionary, key: &[u8]) -> Option<f64> {
    let obj = d.get(key).ok()?;
    obj_real(doc, obj)
}

fn dict_rect(doc: &Document, d: &Dictionary, key: &[u8]) -> Option<(f64, f64, f64, f64)> {
    let obj = d.get(key).ok()?;
    let (_, resolved) = doc.dereference(obj).ok()?;
    let arr = resolved.as_array().ok()?;
    if arr.len() < 4 {
        return None;
    }
    Some((
        obj_real(doc, &arr[0])?,
        obj_real(doc, &arr[1])?,
        obj_real(doc, &arr[2])?,
        obj_real(doc, &arr[3])?,
    ))
}

fn dict_string(doc: &Document, d: &Dictionary, key: &[u8]) -> Option<String> {
    let obj = d.get(key).ok()?;
    let (_, resolved) = doc.dereference(obj).ok()?;
    match resolved {
        Object::String(bytes, _) => Some(decode_pdf_string(bytes)),
        Object::Name(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
        _ => None,
    }
}

fn decode_pdf_doc_encoding_byte(b: u8) -> char {
    const TABLE_80_A0: [char; 33] = [
        '\u{2022}', // 0x80 bullet
        '\u{2020}', // 0x81 dagger
        '\u{2021}', // 0x82 daggerdbl
        '\u{2026}', // 0x83 ellipsis
        '\u{2014}', // 0x84 emdash
        '\u{2013}', // 0x85 endash
        '\u{0192}', // 0x86 florin
        '\u{2044}', // 0x87 fraction
        '\u{2039}', // 0x88 guilsinglleft
        '\u{203A}', // 0x89 guilsinglright
        '\u{2212}', // 0x8A minus
        '\u{2030}', // 0x8B perthousand
        '\u{201E}', // 0x8C quotedblbase
        '\u{201C}', // 0x8D quotedblleft
        '\u{201D}', // 0x8E quotedblright
        '\u{2018}', // 0x8F quoteleft
        '\u{2019}', // 0x90 quoteright
        '\u{201A}', // 0x91 quotesinglbase
        '\u{2122}', // 0x92 trademark
        '\u{FB01}', // 0x93 fi
        '\u{FB02}', // 0x94 fl
        '\u{0141}', // 0x95 Lslash
        '\u{0152}', // 0x96 OE
        '\u{0160}', // 0x97 Scaron
        '\u{0178}', // 0x98 Ydieresis
        '\u{017D}', // 0x99 Zcaron
        '\u{0131}', // 0x9A dotlessi
        '\u{0142}', // 0x9B lslash
        '\u{0153}', // 0x9C oe
        '\u{0161}', // 0x9D scaron
        '\u{017E}', // 0x9E zcaron
        '\u{FFFD}', // 0x9F undefined
        '\u{20AC}', // 0xA0 Euro
    ];
    if (0x80..=0xA0).contains(&b) {
        TABLE_80_A0[(b - 0x80) as usize]
    } else if b == 0xAD {
        '\u{00AD}'
    } else {
        b as char
    }
}

fn decode_pdf_string(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let u16s: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&u16s)
    } else if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        String::from_utf8_lossy(rest).into_owned()
    } else if let Ok(s) = std::str::from_utf8(bytes) {
        s.to_owned()
    } else {
        bytes.iter().copied().map(decode_pdf_doc_encoding_byte).collect()
    }
}

fn encode_pdf_string(text: &str) -> Object {
    if text.is_ascii() {
        Object::String(text.as_bytes().to_vec(), StringFormat::Literal)
    } else {
        let mut out = Vec::with_capacity(2 + text.len() * 2);
        out.extend_from_slice(&[0xFE, 0xFF]);
        for u in text.encode_utf16() {
            out.extend_from_slice(&u.to_be_bytes());
        }
        Object::String(out, StringFormat::Hexadecimal)
    }
}

fn try_read_pdf_color(doc: &Document, d: &Dictionary, key: &[u8]) -> Option<String> {
    let obj = d.get(key).ok()?;
    let arr = doc.dereference(obj).ok()?.1.as_array().ok()?;
    if arr.len() < 3 {
        return None;
    }
    let r = (obj_real(doc, &arr[0])?.clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (obj_real(doc, &arr[1])?.clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (obj_real(doc, &arr[2])?.clamp(0.0, 1.0) * 255.0).round() as u8;
    Some(format!("#FF{r:02X}{g:02X}{b:02X}"))
}

fn read_border_style(doc: &Document, d: &Dictionary) -> Border {
    if let Ok(bs_obj) = d.get(b"BS") {
        if let Ok((_, Object::Dictionary(bs))) = doc.dereference(bs_obj) {
            if let Ok(s) = bs.get(b"S").and_then(|o| o.as_name()) {
                return if s.eq_ignore_ascii_case(b"D") {
                    Border::Dashed
                } else {
                    Border::Solid
                };
            }
        }
    }
    if dict_string(doc, d, b"PdfViewerBorderStyle")
        .is_some_and(|s| s.eq_ignore_ascii_case("Dashed"))
    {
        Border::Dashed
    } else {
        Border::Solid
    }
}

fn write_border_style(d: &mut Dictionary, style: Border) {
    let mut bs = Dictionary::new();
    bs.set("W", Object::Real(1.0));
    match style {
        Border::Dashed => {
            bs.set("S", Object::Name(b"D".to_vec()));
            bs.set("D", Object::Array(vec![Object::Real(3.0), Object::Real(3.0)]));
            d.set("PdfViewerBorderStyle", encode_pdf_string("Dashed"));
        }
        Border::Solid => {
            bs.set("S", Object::Name(b"S".to_vec()));
        }
    }
    d.set("BS", Object::Dictionary(bs));
    d.set(
        "Border",
        Object::Array(vec![Object::Real(0.0), Object::Real(0.0), Object::Real(1.0)]),
    );
}

fn resolve_loaded_font_family(res_name: &str) -> &'static str {
    let clean = res_name.trim_start_matches('/');
    if clean.eq_ignore_ascii_case("ArialUnicode") || clean.eq_ignore_ascii_case("ArialUnicodeBold") {
        "Arial Unicode MS"
    } else {
        "Arial"
    }
}

fn is_bold_font_resource(doc: &Document, annot: &Dictionary, res_name: &str) -> bool {
    let clean = res_name.trim_start_matches('/');
    if clean.eq_ignore_ascii_case("ArialBold") {
        return true;
    }
    let bold_from_dict = annot
        .get(b"DR")
        .ok()
        .and_then(|o| doc.dereference(o).ok())
        .and_then(|(_, o)| o.as_dict().ok())
        .and_then(|dr| dr.get(b"Font").ok())
        .and_then(|o| doc.dereference(o).ok())
        .and_then(|(_, o)| o.as_dict().ok())
        .and_then(|fonts| fonts.get(clean.as_bytes()).ok())
        .and_then(|o| doc.dereference(o).ok())
        .and_then(|(_, o)| o.as_dict().ok())
        .and_then(|fd| fd.get(b"BaseFont").ok())
        .and_then(|o| o.as_name().ok())
        .is_some_and(|n| String::from_utf8_lossy(n).to_ascii_lowercase().contains("bold"));
    bold_from_dict || clean.to_ascii_lowercase().contains("bold")
}

fn parse_alignment(val: &str, m: &mut Annotation) {
    let mut parts = val.split(',').map(str::trim);
    if let Some(h) = parts.next() {
        if h.eq_ignore_ascii_case("Center") {
            m.horizontal_text_alignment = Horizontal::Center;
        } else if h.eq_ignore_ascii_case("Right") {
            m.horizontal_text_alignment = Horizontal::Right;
        } else if h.eq_ignore_ascii_case("Left") {
            m.horizontal_text_alignment = Horizontal::Left;
        }
    }
    if let Some(v) = parts.next() {
        if v.eq_ignore_ascii_case("Center") {
            m.vertical_text_alignment = Vertical::Center;
        } else if v.eq_ignore_ascii_case("Bottom") {
            m.vertical_text_alignment = Vertical::Bottom;
        } else if v.eq_ignore_ascii_case("Top") {
            m.vertical_text_alignment = Vertical::Top;
        }
    }
}

fn create_default_style(m: &Annotation) -> String {
    let (r, g, b) = parse_color(&m.font_color_hex).unwrap_or((0, 0, 0));
    let weight = if !needs_unicode(&m.text) && m.is_bold { "bold" } else { "normal" };
    let align = match m.horizontal_text_alignment {
        Horizontal::Center => "center",
        Horizontal::Right => "right",
        Horizontal::Left => "left",
    };
    let family = if needs_unicode(&m.text) { "Arial Unicode MS" } else { "Arial" };
    format!(
        "font: {weight} {family} {}pt; text-align:{align}; color:#{r:02X}{g:02X}{b:02X}",
        fmt_num(m.font_size)
    )
}

fn create_rich_text(m: &Annotation) -> String {
    let (r, g, b) = parse_color(&m.font_color_hex).unwrap_or((0, 0, 0));
    let weight = if !needs_unicode(&m.text) && m.is_bold { "bold" } else { "normal" };
    let align = match m.horizontal_text_alignment {
        Horizontal::Center => "center",
        Horizontal::Right => "right",
        Horizontal::Left => "left",
    };
    let family = if needs_unicode(&m.text) { "Arial Unicode MS" } else { "Arial" };
    let escaped = m
        .text
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
        .replace("\r\n", "<br/>")
        .replace('\r', "<br/>")
        .replace('\n', "<br/>");
    format!(
        "<?xml version=\"1.0\"?><body xmlns=\"http://www.w3.org/1999/xhtml\" \
         xmlns:xfa=\"http://www.xfa.org/schema/xfa-data/1.0/\" \
         xfa:contentType=\"text/html\" xfa:APIVersion=\"Acrobat:9.3.3\" xfa:spec=\"2.0.2\" \
         style=\"font-family:{family},sans-serif;font-size:{}pt;font-weight:{weight};font-style:normal;text-align:{align};color:#{r:02X}{g:02X}{b:02X}\">\
         <p dir=\"ltr\">{escaped}</p></body>",
        fmt_num(m.font_size)
    )
}

fn parse_color(value: &str) -> Option<(u8, u8, u8)> {
    let t = value.trim();
    if let Some(hex) = t.strip_prefix('#') {
        if !hex.is_ascii() {
            return None;
        }
        return match hex.len() {
            3 => {
                let d = |i| u8::from_str_radix(&hex[i..=i], 16).ok().map(|v| v * 17);
                Some((d(0)?, d(1)?, d(2)?))
            }
            4 => {
                let d = |i| u8::from_str_radix(&hex[i..=i], 16).ok().map(|v| v * 17);
                Some((d(1)?, d(2)?, d(3)?))
            }
            6 => Some((
                u8::from_str_radix(&hex[0..2], 16).ok()?,
                u8::from_str_radix(&hex[2..4], 16).ok()?,
                u8::from_str_radix(&hex[4..6], 16).ok()?,
            )),
            8 => Some((
                u8::from_str_radix(&hex[2..4], 16).ok()?,
                u8::from_str_radix(&hex[4..6], 16).ok()?,
                u8::from_str_radix(&hex[6..8], 16).ok()?,
            )),
            _ => None,
        };
    }
    match t.to_ascii_lowercase().as_str() {
        "black" => Some((0, 0, 0)),
        "white" => Some((255, 255, 255)),
        "red" => Some((255, 0, 0)),
        "green" => Some((0, 128, 0)),
        "blue" => Some((0, 0, 255)),
        "yellow" => Some((255, 255, 0)),
        "gray" | "grey" => Some((128, 128, 128)),
        "lightblue" => Some((173, 216, 230)),
        "skyblue" => Some((135, 206, 235)),
        _ => None,
    }
}

fn fmt_num(v: f64) -> String {
    if !v.is_finite() {
        return "0".to_owned();
    }
    let s = format!("{v:.4}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() || s == "-0" {
        "0".to_owned()
    } else {
        s.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_color_rejects_non_ascii_without_panicking() {
        assert_eq!(parse_color("#红"), None);
        assert_eq!(parse_color("#😀"), None);
        assert_eq!(parse_color("#红色"), None);
        assert_eq!(parse_color("#FF8000"), Some((255, 128, 0)));
        assert_eq!(parse_color("#f08"), Some((255, 0, 136)));
        assert_eq!(parse_color("#80112233"), Some((0x11, 0x22, 0x33)));
    }

    #[test]
    fn wrap_text_single_pass_handles_ascii_and_cjk() {
        let mut widths = HashMap::new();
        widths.insert(' ', 0.25);
        for c in "hello".chars() {
            widths.insert(c, 0.5);
        }
        let font = EmbeddedFont {
            obj_id: (1, 0),
            subset_tag: "AAAAAA".to_owned(),
            char_to_gid: HashMap::new(),
            char_widths: widths,
        };
        let lines = wrap_text("hello hello", &font, 10.0, 30.0);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].0, "hello");
        assert!((lines[0].1 - 25.0).abs() < 1e-6);
        assert_eq!(lines[1].0, "hello");

        let cjk = wrap_text("受试者编号", &font, 10.0, 22.0);
        assert_eq!(cjk.len(), 3);
        assert_eq!(cjk[0].0, "受试");
        assert_eq!(cjk[1].0, "者编");
        assert_eq!(cjk[2].0, "号");
        assert!((cjk[0].1 - 20.0).abs() < 1e-6);
    }

    #[test]
    fn ensure_page_fonts_preserves_inherited_resources() {
        let mut doc = Document::with_version("1.5");
        let inherited_font_id = doc.add_object(Object::Dictionary(Dictionary::new()));
        let mut inherited_fonts = Dictionary::new();
        inherited_fonts.set("F1", Object::Reference(inherited_font_id));
        let mut inherited_res = Dictionary::new();
        inherited_res.set("Font", Object::Dictionary(inherited_fonts));
        inherited_res.set("XObject", Object::Dictionary(Dictionary::new()));
        let inherited_res_id = doc.add_object(Object::Dictionary(inherited_res));

        let page_id = doc.add_object(Object::Dictionary(Dictionary::from_iter(vec![
            ("Type", Object::Name(b"Page".to_vec())),
        ])));
        let pages_id = doc.add_object(Object::Dictionary(Dictionary::from_iter(vec![
            ("Type", Object::Name(b"Pages".to_vec())),
            ("Kids", Object::Array(vec![Object::Reference(page_id)])),
            ("Count", Object::Integer(1)),
            ("Resources", Object::Reference(inherited_res_id)),
        ])));
        doc.get_dictionary_mut(page_id)
            .unwrap()
            .set("Parent", Object::Reference(pages_id));
        let catalog_id = doc.add_object(Object::Dictionary(Dictionary::from_iter(vec![
            ("Type", Object::Name(b"Catalog".to_vec())),
            ("Pages", Object::Reference(pages_id)),
        ])));
        doc.trailer.set("Root", Object::Reference(catalog_id));

        let new_font_id = doc.add_object(Object::Dictionary(Dictionary::new()));
        let mut add = BTreeSet::new();
        add.insert(("AcrfTEST_Arial".to_owned(), new_font_id));
        ensure_page_fonts(&mut doc, page_id, &add);

        let page_res = doc
            .get_dictionary(page_id)
            .unwrap()
            .get(b"Resources")
            .unwrap()
            .as_dict()
            .unwrap();
        assert!(page_res.get(b"XObject").is_ok());
        let font_dict = doc
            .dereference(page_res.get(b"Font").unwrap())
            .unwrap()
            .1
            .as_dict()
            .unwrap();
        assert!(font_dict.get(b"F1").is_ok());
        assert!(font_dict.get(b"AcrfTEST_Arial").is_ok());
    }

    #[test]
    fn compact_w_array_groups_contiguous_gids() {
        let mut map = BTreeMap::new();
        map.insert(1, 500);
        map.insert(2, 600);
        map.insert(5, 700);
        let arr = compact_w_array(&map);
        assert_eq!(arr.len(), 4);
        assert_eq!(arr[0], Object::Integer(1));
        assert_eq!(
            arr[1],
            Object::Array(vec![Object::Integer(500), Object::Integer(600)])
        );
        assert_eq!(arr[2], Object::Integer(5));
        assert_eq!(arr[3], Object::Array(vec![Object::Integer(700)]));
    }

    #[test]
    fn parse_da_handles_reordered_ops_grayscale_and_rounding() {
        let (font, color) = parse_da("0.5 0.5019608 1 rg /Arial 12 Tf");
        assert_eq!(font, Some(("Arial".to_owned(), 12.0)));
        assert_eq!(color.as_deref(), Some("#8080FF"));

        let (font, color) = parse_da("0.5 g /ArialBold 10 Tf");
        assert_eq!(font, Some(("ArialBold".to_owned(), 10.0)));
        assert_eq!(color.as_deref(), Some("#808080"));
    }

    #[test]
    fn decode_pdf_string_supports_pdf_doc_encoding() {
        let decoded = decode_pdf_string(&[0x80, b' ', 0x84, b' ', 0x8D, b'A', 0x8E, b' ', 0xA0]);
        assert_eq!(decoded, "\u{2022} \u{2014} \u{201C}A\u{201D} \u{20AC}");
    }

    #[test]
    fn dict_helpers_resolve_indirect_references() {
        let mut doc = Document::with_version("1.5");
        let b_id = doc.add_object(Object::Boolean(true));
        let r_id = doc.add_object(Object::Real(12.5));
        let x2_id = doc.add_object(Object::Integer(110));
        let rect_id = doc.add_object(Object::Array(vec![
            Object::Real(10.0),
            Object::Real(20.0),
            Object::Reference(x2_id),
            Object::Real(60.0),
        ]));
        let mut d = Dictionary::new();
        d.set("Flag", Object::Reference(b_id));
        d.set("Num", Object::Reference(r_id));
        d.set("Rect", Object::Reference(rect_id));

        assert_eq!(dict_bool(&doc, &d, b"Flag"), Some(true));
        assert_eq!(dict_real(&doc, &d, b"Num"), Some(12.5));
        assert_eq!(dict_rect(&doc, &d, b"Rect"), Some((10.0, 20.0, 110.0, 60.0)));
    }

    #[test]
    fn finite_or_sanitizes_nan_and_inf() {
        assert_eq!(finite_or(f64::NAN, 1.0), 1.0);
        assert_eq!(finite_or(f64::INFINITY, 2.0), 2.0);
        assert_eq!(finite_or(f64::NEG_INFINITY, 3.0), 3.0);
        assert_eq!(finite_or(4.5, 0.0), 4.5);
    }
}
