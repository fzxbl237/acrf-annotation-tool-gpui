use std::collections::{BTreeMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;

use crate::model::{Callout, Row};

use super::pdfium::{ExtractedPage, PdfLetter, PdfPathRect, PdfiumDocument};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CrfDatabase {
    Rave,
    VieDoc,
    AuroraPrime,
    Taimei,
    Clinflash,
}

impl CrfDatabase {
    fn parse(name: &str) -> Result<Self, String> {
        match name.trim().to_ascii_lowercase().as_str() {
            "rave" => Ok(Self::Rave),
            "viedoc" => Ok(Self::VieDoc),
            "auroraprime" => Ok(Self::AuroraPrime),
            "taimei" => Ok(Self::Taimei),
            "clinflash" => Ok(Self::Clinflash),
            _ => Err(format!("无效的 database：{name}。")),
        }
    }
}

#[derive(Clone, Debug, Default)]
struct ExtractedAnnotation {
    form_name: Option<String>,
    page_num: i32,
    kind: String,
    text: String,
    x: i32,
    y: i32,
    order_y: i32,
}

pub fn extract(doc: &PdfiumDocument, database: &str) -> Result<Vec<Row>, String> {
    let db = CrfDatabase::parse(database)?;
    let mut pages = Vec::with_capacity(doc.pages.len());
    for i in 0..doc.pages.len() {
        pages.push(doc.extract_page(i)?);
    }
    let extracted = match db {
        CrfDatabase::Rave => rave_extract(&pages)?,
        CrfDatabase::VieDoc => viedoc_extract(&pages)?,
        CrfDatabase::AuroraPrime => aurora_prime_extract(&pages)?,
        CrfDatabase::Taimei => taimei_extract(&pages),
        CrfDatabase::Clinflash => clinflash_extract(&pages)?,
    };
    Ok(extracted
        .into_iter()
        .map(|a| Row {
            form_name: a.form_name,
            page_num: a.page_num,
            text: a.text,
            kind: a.kind,
            x: a.x,
            y: a.y,
            width: 0,
            line: 1,
            annotation_unique_id: uuid::Uuid::new_v4().to_string(),
            callout: Callout::default(),
            ..Row::default()
        })
        .collect())
}

// ---- Geometry / Layout Primitives -----------------------------------------

#[derive(Clone, Copy, Debug)]
struct BBox {
    left: f64,
    right: f64,
    bottom: f64,
    top: f64,
}

impl BBox {
    fn from_letter(l: &PdfLetter) -> Self {
        Self {
            left: l.left,
            right: l.right,
            bottom: l.bottom,
            top: l.top,
        }
    }

    fn union(self, other: Self) -> Self {
        Self {
            left: self.left.min(other.left),
            right: self.right.max(other.right),
            bottom: self.bottom.min(other.bottom),
            top: self.top.max(other.top),
        }
    }

    fn union_all(iter: impl IntoIterator<Item = Self>) -> Self {
        let mut it = iter.into_iter();
        let Some(mut acc) = it.next() else {
            return Self { left: 0.0, right: 0.0, bottom: 0.0, top: 0.0 };
        };
        for b in it {
            acc = acc.union(b);
        }
        acc
    }

    fn height(self) -> f64 {
        (self.top - self.bottom).max(0.0)
    }

    fn centroid(self) -> (f64, f64) {
        ((self.left + self.right) * 0.5, (self.bottom + self.top) * 0.5)
    }

    fn bottom_left(self) -> (f64, f64) {
        (self.left, self.bottom)
    }

    fn bottom_right(self) -> (f64, f64) {
        (self.right, self.bottom)
    }

    fn top_left(self) -> (f64, f64) {
        (self.left, self.top)
    }
}

#[derive(Clone, Debug)]
struct Word {
    text: String,
    bbox: BBox,
}

#[derive(Clone, Debug)]
struct TextLine {
    text: String,
    bbox: BBox,
    words: Vec<Word>,
}

impl TextLine {
    fn from_words(mut words: Vec<Word>, sep: &str) -> Self {
        words.sort_by(|a, b| a.bbox.left.total_cmp(&b.bbox.left));
        let bbox = BBox::union_all(words.iter().map(|w| w.bbox));
        let text = words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(sep);
        Self { text, bbox, words }
    }
}

#[derive(Clone, Debug)]
struct TextBlock {
    text: String,
    bbox: BBox,
}

impl TextBlock {
    fn from_lines(lines: Vec<TextLine>, sep: &str) -> Self {
        let bbox = BBox::union_all(lines.iter().map(|l| l.bbox));
        let text = lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join(sep);
        Self { text, bbox }
    }
}

fn euclid(a: (f64, f64), b: (f64, f64)) -> f64 {
    (b.0 - a.0).hypot(b.1 - a.1)
}

fn bound_angle_180(deg: f64) -> f64 {
    if !deg.is_finite() {
        return 0.0;
    }
    let r = (deg + 180.0).rem_euclid(360.0) - 180.0;
    if r == -180.0 { 180.0 } else { r }
}

fn angle_deg(a: (f64, f64), b: (f64, f64)) -> f64 {
    (b.1 - a.1).atan2(b.0 - a.0).to_degrees()
}

fn angle_wl(pivot: &Word, candidate: &Word) -> f64 {
    let mut a = bound_angle_180(angle_deg(pivot.bbox.bottom_right(), candidate.bbox.bottom_left()));
    if a > 90.0 {
        a -= 180.0;
    } else if a < -90.0 {
        a += 180.0;
    }
    a
}

fn angle_bl(pivot: &Word, candidate: &Word) -> f64 {
    let mut a = bound_angle_180(angle_deg(pivot.bbox.centroid(), candidate.bbox.centroid()));
    if a < 0.0 {
        a += 180.0;
    }
    a
}

/// Port of PdfPig's NearestNeighbourWordExtractor for horizontal text.
fn extract_words(letters: &[PdfLetter]) -> Vec<Word> {
    let mut filtered: Vec<(&PdfLetter, f64)> = letters
        .iter()
        .filter(|l| !l.value.trim().is_empty())
        .map(|l| (l, (l.bottom + l.top) * 0.5))
        .collect();
    if filtered.is_empty() {
        return Vec::new();
    }
    filtered.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.left.total_cmp(&b.0.left)));

    let n = filtered.len();
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }
    let union = |parent: &mut [usize], a: usize, b: usize| {
        let ra = find(parent, a);
        let rb = find(parent, b);
        if ra != rb {
            parent[rb] = ra;
        }
    };

    for i in 0..n {
        let (a, a_mid_y) = filtered[i];
        let a_h = (a.top - a.bottom).abs().max(a.font_size).max(1.0);
        let a_w = (a.right - a.left).abs();
        let max_dist = (a_w * 0.25).max(a_h * 0.35).min(a_h * 0.55);
        let y_tol = a_h * 0.6;
        let lo = filtered.partition_point(|&(_, y)| y < a_mid_y - y_tol);
        let hi = filtered.partition_point(|&(_, y)| y <= a_mid_y + y_tol);

        let mut best: Option<(usize, f64)> = None;
        for j in lo..hi {
            if i == j {
                continue;
            }
            let (b, _) = filtered[j];
            // Require `b` to lie to the right of `a` and bound overlap by character width
            // so narrow glyphs ('i', 'l') do not union backwards and split words.
            let b_w = (b.right - b.left).abs();
            let a_cx = (a.left + a.right) * 0.5;
            let b_cx = (b.left + b.right) * 0.5;
            if b.left < a.left || b_cx <= a_cx {
                continue;
            }
            let dx = b.left - a.right;
            if dx < -a_w.min(b_w) * 0.4 {
                continue;
            }
            let dist = dx.max(0.0).hypot(b.baseline_y - a.baseline_y);
            if dist <= max_dist && best.is_none_or(|(_, d)| dist < d) {
                best = Some((j, dist));
            }
        }
        if let Some((j, _)) = best {
            union(&mut parent, i, j);
        }
    }

    let mut groups: BTreeMap<usize, Vec<&PdfLetter>> = BTreeMap::new();
    for (i, (l, _)) in filtered.into_iter().enumerate() {
        groups.entry(find(&mut parent, i)).or_default().push(l);
    }

    groups
        .into_values()
        .map(|mut gl| {
            gl.sort_by(|a, b| a.left.total_cmp(&b.left));
            let bbox = BBox::union_all(gl.iter().copied().map(BBox::from_letter));
            let text = gl.iter().map(|l| l.value.as_str()).collect::<String>();
            Word { text, bbox }
        })
        .collect()
}

/// Union-find clustering helper mirroring PdfPig's Clustering.NearestNeighbours.
fn cluster_indices<T>(
    items: &[T],
    max_dist: f64,
    bbox_fn: impl Fn(&T) -> BBox,
    dist_fn: impl Fn(&T, &T) -> f64,
    filter_fn: impl Fn(&T, &T) -> bool,
) -> Vec<Vec<usize>> {
    let n = items.len();
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }
    for i in 0..n {
        let bi = bbox_fn(&items[i]);
        let mut best: Option<(usize, f64)> = None;
        for j in 0..n {
            if i == j {
                continue;
            }
            let bj = bbox_fn(&items[j]);
            let min_dx = (bi.left - bj.right).max(bj.left - bi.right).max(0.0);
            let min_dy = (bi.bottom - bj.top).max(bj.bottom - bi.top).max(0.0);
            if min_dx > max_dist || min_dy > max_dist {
                continue;
            }
            if !filter_fn(&items[i], &items[j]) {
                continue;
            }
            let d = dist_fn(&items[i], &items[j]);
            if d <= max_dist && best.is_none_or(|(_, bd)| d < bd) {
                best = Some((j, d));
            }
        }
        if let Some((j, _)) = best {
            let ri = find(&mut parent, i);
            let rj = find(&mut parent, j);
            if ri != rj {
                parent[rj] = ri;
            }
        }
    }
    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for i in 0..n {
        groups.entry(find(&mut parent, i)).or_default().push(i);
    }
    groups.into_values().collect()
}

fn peak_average_distance(distances: &[f64], bin_length: usize) -> Option<f64> {
    if distances.is_empty() || bin_length == 0 {
        return None;
    }
    let mut max_val = 0.0_f64;
    let mut has_valid = false;
    for &d in distances {
        if d.is_finite() && d >= 0.0 {
            has_valid = true;
            if d > max_val {
                max_val = d;
            }
        }
    }
    if !has_valid {
        return None;
    }
    let effective_bin = if max_val > 0.0 && (bin_length as f64) > max_val {
        max_val.ceil().max(1.0)
    } else {
        bin_length as f64
    };
    let mut bins: BTreeMap<u64, (usize, f64)> = BTreeMap::new();
    for &d in distances {
        if !d.is_finite() || d < 0.0 {
            continue;
        }
        let idx = (d / effective_bin).floor() as u64;
        bins.entry(idx)
            .and_modify(|(cnt, sum)| {
                *cnt += 1;
                *sum += d;
            })
            .or_insert((1, d));
    }
    let (_, &(cnt, sum)) = bins.iter().max_by_key(|(_, (cnt, _))| *cnt)?;
    (cnt > 0).then(|| sum / cnt as f64)
}

#[inline]
fn track_top2(top: &mut [Option<(usize, f64)>; 2], idx: usize, dist_sq: f64) {
    match top[0] {
        None => top[0] = Some((idx, dist_sq)),
        Some((_, d0)) if dist_sq < d0 => {
            top[1] = top[0];
            top[0] = Some((idx, dist_sq));
        }
        _ => match top[1] {
            None => top[1] = Some((idx, dist_sq)),
            Some((_, d1)) if dist_sq < d1 => top[1] = Some((idx, dist_sq)),
            _ => {}
        },
    }
}

fn docstrum_lines(words: &[Word], fixed_wl_dist: Option<f64>) -> Vec<TextLine> {
    let words: Vec<Word> = words.iter().filter(|w| !w.text.trim().is_empty()).cloned().collect();
    if words.is_empty() {
        return Vec::new();
    }
    let max_wl = match fixed_wl_dist {
        Some(fixed) => fixed,
        None => {
            let mut wl_dists = Vec::new();
            for (i, w) in words.iter().enumerate() {
                let p0 = w.bbox.bottom_right();
                let mut top2: [Option<(usize, f64)>; 2] = [None, None];
                for (j, c) in words.iter().enumerate() {
                    if j == i {
                        continue;
                    }
                    let p1 = c.bbox.bottom_left();
                    let dx = p1.0 - p0.0;
                    let dy = p1.1 - p0.1;
                    track_top2(&mut top2, j, dx * dx + dy * dy);
                }
                for entry in top2.into_iter().flatten() {
                    let (j, d_sq) = entry;
                    let ang = angle_wl(w, &words[j]);
                    if (-30.0..=30.0).contains(&ang) {
                        wl_dists.push(d_sq.sqrt());
                    }
                }
            }
            3.0 * peak_average_distance(&wl_dists, 10).unwrap_or(0.0)
        }
    };

    let line_groups = cluster_indices(
        &words,
        max_wl,
        |w| w.bbox,
        |a, b| euclid(a.bbox.bottom_right(), b.bbox.bottom_left()),
        |a, b| (-30.0..=30.0).contains(&angle_wl(a, b)),
    );
    let mut lines: Vec<TextLine> = line_groups
        .into_iter()
        .map(|idxs| {
            let ws = idxs.into_iter().map(|i| words[i].clone()).collect();
            TextLine::from_words(ws, " ")
        })
        .collect();
    lines.sort_by(|a, b| {
        b.bbox
            .bottom
            .total_cmp(&a.bbox.bottom)
            .then_with(|| a.bbox.left.total_cmp(&b.bbox.left))
    });
    lines
}

fn docstrum_blocks(words: &[Word], fixed_wl_dist: Option<f64>, line_sep: &str) -> Vec<TextBlock> {
    let non_empty: Vec<Word> = words.iter().filter(|w| !w.text.trim().is_empty()).cloned().collect();
    if non_empty.is_empty() {
        return Vec::new();
    }

    let mut bl_dists = Vec::new();
    for (i, w) in non_empty.iter().enumerate() {
        let p0 = w.bbox.bottom_left();
        let mut top2: [Option<(usize, f64)>; 2] = [None, None];
        for (j, c) in non_empty.iter().enumerate() {
            if j == i {
                continue;
            }
            let p1 = c.bbox.top_left();
            let dx = p1.0 - p0.0;
            let dy = p1.1 - p0.1;
            track_top2(&mut top2, j, dx * dx + dy * dy);
        }
        for entry in top2.into_iter().flatten() {
            let c = &non_empty[entry.0];
            let mut ang = angle_bl(w, c);
            if (45.0..=135.0).contains(&ang) {
                let hyp = euclid(w.bbox.centroid(), c.bbox.centroid());
                if ang > 90.0 {
                    ang -= 180.0;
                }
                let dist = (hyp * (90.0 - ang).to_radians().cos()).abs()
                    - w.bbox.height() * 0.5
                    - c.bbox.height() * 0.5;
                if dist >= 0.0 {
                    bl_dists.push(dist);
                }
            }
        }
    }

    let lines = docstrum_lines(&non_empty, fixed_wl_dist);
    let max_bl = 1.3 * peak_average_distance(&bl_dists, 10).unwrap_or(0.0);

    let block_groups = cluster_indices(
        &lines,
        max_bl,
        |l| l.bbox,
        |l1, l2| {
            let overlap = l1.bbox.right.min(l2.bbox.right) - l1.bbox.left.max(l2.bbox.left);
            if overlap < -1e-3 {
                f64::INFINITY
            } else {
                (l1.bbox.bottom - l2.bbox.top).abs()
            }
        },
        |_, _| true,
    );
    block_groups
        .into_iter()
        .map(|idxs| {
            let mut ls: Vec<TextLine> = idxs.into_iter().map(|i| lines[i].clone()).collect();
            ls.sort_by(|a, b| {
                b.bbox
                    .bottom
                    .total_cmp(&a.bbox.bottom)
                    .then_with(|| a.bbox.left.total_cmp(&b.bbox.left))
            });
            TextBlock::from_lines(ls, line_sep)
        })
        .collect()
}

fn order_reading(mut blocks: Vec<TextBlock>) -> Vec<TextBlock> {
    if blocks.len() <= 1 {
        return blocks;
    }
    // Strict total order first so Rust 2024 driftsort never sees a non-transitive comparator.
    blocks.sort_by(|a, b| {
        b.bbox
            .top
            .total_cmp(&a.bbox.top)
            .then_with(|| a.bbox.left.total_cmp(&b.bbox.left))
    });
    let mut start = 0usize;
    while start < blocks.len() {
        let row_top = blocks[start].bbox.top;
        let mut end = start + 1;
        while end < blocks.len() && (row_top - blocks[end].bbox.top).abs() <= 3.0 {
            end += 1;
        }
        if end - start > 1 {
            blocks[start..end].sort_by(|a, b| a.bbox.left.total_cmp(&b.bbox.left));
        }
        start = end;
    }
    blocks
}

fn assign_hierarchy(res: &mut [ExtractedAnnotation]) {
    let mut current_header = String::new();
    for a in res.iter_mut() {
        if a.kind == "Header" {
            current_header.clone_from(&a.text);
        }
        a.form_name = Some(current_header.clone());
    }
}

fn map_pages_parallel<F>(pages: &[ExtractedPage], f: F) -> Result<Vec<ExtractedAnnotation>, String>
where
    F: Fn(&ExtractedPage) -> Vec<ExtractedAnnotation> + Sync,
{
    if pages.len() < 4 {
        let mut out = Vec::new();
        for p in pages {
            out.extend(f(p));
        }
        return Ok(out);
    }
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(8)
        .min(pages.len());
    let chunk_size = pages.len().div_ceil(threads);
    let chunks: Vec<&[ExtractedPage]> = pages.chunks(chunk_size).collect();
    let per_chunk: Result<Vec<Vec<ExtractedAnnotation>>, String> = std::thread::scope(|s| {
        let handles: Vec<_> = chunks
            .into_iter()
            .map(|chunk| {
                let f = &f;
                s.spawn(move || {
                    let mut local = Vec::new();
                    for p in chunk {
                        local.extend(f(p));
                    }
                    local
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().map_err(|_| "CRF 抽取工作线程异常中止。".to_owned()))
            .collect()
    });
    let per_chunk = per_chunk?;
    let total = per_chunk.iter().map(Vec::len).sum();
    let mut out = Vec::with_capacity(total);
    for c in per_chunk {
        out.extend(c);
    }
    Ok(out)
}

// ---- Rave -----------------------------------------------------------------

fn rave_extract(pages: &[ExtractedPage]) -> Result<Vec<ExtractedAnnotation>, String> {
    let mut res = map_pages_parallel(pages, rave_extract_page)?;
    assign_hierarchy(&mut res);
    Ok(res)
}

fn rave_extract_page(page: &ExtractedPage) -> Vec<ExtractedAnnotation> {
    let mut res = Vec::new();
    {
        let mut lines_y = Vec::new();
        let mut boxes_y = Vec::new();
        for path in &page.paths {
            if path.left < 300.0 {
                lines_y.push(path.top);
            } else if path.left > 450.0 {
                boxes_y.push(path.top);
            }
        }
        if lines_y.is_empty() {
            return res;
        }
        let words = extract_words(&page.letters);
        let all_lines = docstrum_lines(&words, Some(10.0));
        let max_y = lines_y.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let mut contents = Vec::new();

        let sort_lines = |ls: &mut Vec<TextLine>| {
            ls.sort_by(|a, b| {
                b.bbox
                    .bottom
                    .total_cmp(&a.bbox.bottom)
                    .then_with(|| a.bbox.left.total_cmp(&b.bbox.left))
            });
        };

        let mut header_lines: Vec<TextLine> = all_lines
            .iter()
            .filter(|o| o.bbox.top >= max_y && o.text.starts_with("Form"))
            .cloned()
            .collect();
        if !header_lines.is_empty() {
            sort_lines(&mut header_lines);
            contents.push(TextBlock::from_lines(header_lines, " "));
        }

        let mut order_lines = lines_y;
        order_lines.sort_by(|a, b| b.total_cmp(a));
        order_lines.dedup_by(|a, b| (*a - *b).abs() < 0.5);
        let band_count = order_lines.len().saturating_sub(1);
        for (idx, pair) in order_lines.windows(2).enumerate() {
            let (upper, lower) = (pair[0], pair[1]);
            let is_last = idx + 1 == band_count;
            let in_band = |top: f64| {
                if is_last {
                    top <= upper && top >= lower
                } else {
                    top <= upper && top > lower
                }
            };
            let mut text_lines: Vec<TextLine> = all_lines
                .iter()
                .filter(|o| in_band(o.bbox.top) && o.bbox.left < 300.0)
                .cloned()
                .collect();
            if !text_lines.is_empty() {
                sort_lines(&mut text_lines);
                contents.push(TextBlock::from_lines(text_lines, " "));
            }
            let mut box_lines: Vec<f64> = boxes_y
                .iter()
                .copied()
                .filter(|&o| in_band(o))
                .collect();
            box_lines.sort_by(|a, b| b.total_cmp(a));
            let mut value_lines: Vec<TextLine> = all_lines
                .iter()
                .filter(|o| in_band(o.bbox.top) && o.bbox.left >= 300.0)
                .cloned()
                .collect();
            if box_lines.is_empty() && !value_lines.is_empty() {
                sort_lines(&mut value_lines);
                contents.push(TextBlock::from_lines(value_lines, " "));
            } else {
                for j in 0..box_lines.len() {
                    let box_upper = box_lines[j] as i32;
                    let mut each: Vec<TextLine> = if j + 1 < box_lines.len() {
                        let box_lower = box_lines[j + 1] as i32;
                        value_lines
                            .iter()
                            .filter(|o| (o.bbox.top as i32) <= box_upper && (o.bbox.top as i32) > box_lower)
                            .cloned()
                            .collect()
                    } else {
                        value_lines
                            .iter()
                            .filter(|o| (o.bbox.top as i32) <= box_upper)
                            .cloned()
                            .collect()
                    };
                    if !each.is_empty() {
                        sort_lines(&mut each);
                        contents.push(TextBlock::from_lines(each, " "));
                    }
                }
            }
        }

        for block in order_reading(contents) {
            let kind = if block.text.starts_with("Form:") {
                "Header"
            } else if block.bbox.left < 300.0 {
                "Variable"
            } else {
                "Value"
            };
            res.push(ExtractedAnnotation {
                form_name: None,
                page_num: page.number,
                kind: kind.to_owned(),
                text: block.text,
                x: block.bbox.right as i32,
                y: block.bbox.bottom as i32,
                order_y: 0,
            });
        }
    }
    res
}

// ---- VieDoc ---------------------------------------------------------------

fn is_viedoc_header(size: f64) -> bool {
    (size - 24.0).abs() < 0.05
}

fn is_viedoc_variable(size: f64) -> bool {
    (size - 16.0).abs() < 0.05 || (size - 17.6).abs() < 0.05
}

fn is_viedoc_value(size: f64) -> bool {
    (size - 14.0).abs() < 0.05 || (size - 14.4).abs() < 0.05 || (size - 15.0).abs() < 0.05
}

fn viedoc_text_blocks(letters: &[PdfLetter]) -> Vec<TextBlock> {
    static HASH_NUM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^#\d+$").unwrap());
    let words = extract_words(letters);
    let raw_lines = docstrum_lines(&words, None);

    let mut lines = Vec::new();
    for tl in raw_lines {
        let mut ws = tl.words;
        ws.sort_by(|a, b| {
            b.bbox
                .bottom
                .total_cmp(&a.bbox.bottom)
                .then_with(|| a.bbox.left.total_cmp(&b.bbox.left))
        });
        let mut cur: Vec<Word> = Vec::new();
        let mut prev: Option<BBox> = None;
        for w in ws {
            if let Some(pb) = prev {
                if (w.bbox.left - pb.right).abs() >= 18.1 {
                    let sub = TextLine::from_words(std::mem::take(&mut cur), " ");
                    if !HASH_NUM.is_match(&sub.text) {
                        lines.push(sub);
                    }
                }
            }
            prev = Some(w.bbox);
            cur.push(w);
        }
        if !cur.is_empty() {
            let sub = TextLine::from_words(cur, " ");
            if !HASH_NUM.is_match(&sub.text) {
                lines.push(sub);
            }
        }
    }

    lines.sort_by(|a, b| {
        b.bbox
            .bottom
            .total_cmp(&a.bbox.bottom)
            .then_with(|| a.bbox.left.total_cmp(&b.bbox.left))
    });

    let mut res = Vec::new();
    let mut cur: Vec<TextLine> = Vec::new();
    let mut prev: Option<BBox> = None;
    for tl in lines {
        if let Some(pb) = prev {
            let dy = (tl.bbox.bottom - pb.bottom).abs();
            let dx = (tl.bbox.left - pb.right).abs();
            if dy >= 12.1 || (dx >= 18.1 && dy < 2.0) {
                res.push(TextBlock::from_lines(std::mem::take(&mut cur), "\n"));
            }
        }
        prev = Some(tl.bbox);
        cur.push(tl);
    }
    if !cur.is_empty() {
        res.push(TextBlock::from_lines(cur, "\n"));
    }
    res
}

fn viedoc_extract(pages: &[ExtractedPage]) -> Result<Vec<ExtractedAnnotation>, String> {
    let mut specs: Vec<(&ExtractedPage, f64, f64, bool)> = Vec::with_capacity(pages.len());
    let mut current_type = "";

    for page in pages {
        let header = page.letters.iter().find(|o| is_viedoc_header(o.font_size));
        // Exclude header-sized bold letters so a bold 24pt form title is not misclassified as CodeList.
        let codelist = page
            .letters
            .iter()
            .find(|o| o.font_name.contains("Bold") && o.font_size > 16.0 && !is_viedoc_header(o.font_size));
        let mut high = 1000.0;
        let mut low = 35.0;
        if let Some(h) = header {
            high = h.baseline_y;
            current_type = "Header";
        }
        if let Some(c) = codelist {
            low = c.baseline_y;
            current_type = "CodeList";
        }
        let active = header.is_some() || codelist.is_some() || current_type == "Header";
        specs.push((page, high, low, active));
    }

    let extract_one = |page: &ExtractedPage, high: f64, low: f64| -> Vec<ExtractedAnnotation> {
        let filtered: Vec<&PdfLetter> = page
            .letters
            .iter()
            .filter(|o| high - o.baseline_y > -0.0001 && o.baseline_y - low > 1.0)
            .collect();
        let var_l: Vec<PdfLetter> = filtered.iter().copied().filter(|o| is_viedoc_variable(o.font_size)).cloned().collect();
        let hdr_l: Vec<PdfLetter> = filtered.iter().copied().filter(|o| is_viedoc_header(o.font_size)).cloned().collect();
        let val_l: Vec<PdfLetter> = filtered.iter().copied().filter(|o| is_viedoc_value(o.font_size)).cloned().collect();

        let mut local = Vec::new();
        for (kind, letters) in [("Variable", var_l), ("Header", hdr_l), ("Value", val_l)] {
            for tb in viedoc_text_blocks(&letters) {
                let order_y = if kind == "Value" {
                    (tb.bbox.bottom - 3.0) as i32
                } else {
                    tb.bbox.bottom as i32
                };
                local.push(ExtractedAnnotation {
                    form_name: None,
                    page_num: page.number,
                    kind: kind.to_owned(),
                    text: tb.text.replace(['\r', '\n'], " "),
                    x: tb.bbox.right as i32,
                    y: tb.bbox.bottom as i32,
                    order_y,
                });
            }
        }
        local
    };

    let active_specs: Vec<_> = specs.into_iter().filter(|s| s.3).collect();
    let mut res = if active_specs.len() < 4 {
        let mut out = Vec::new();
        for (page, high, low, _) in active_specs {
            out.extend(extract_one(page, high, low));
        }
        out
    } else {
        let threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .min(8)
            .min(active_specs.len());
        let chunk_size = active_specs.len().div_ceil(threads);
        let chunks: Vec<_> = active_specs.chunks(chunk_size).collect();
        let per_chunk: Result<Vec<Vec<ExtractedAnnotation>>, String> = std::thread::scope(|s| {
            let handles: Vec<_> = chunks
                .into_iter()
                .map(|chunk| {
                    s.spawn(move || {
                        let mut local = Vec::new();
                        for &(page, high, low, _) in chunk {
                            local.extend(extract_one(page, high, low));
                        }
                        local
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().map_err(|_| "VieDoc CRF 抽取工作线程异常中止。".to_owned()))
                .collect()
        });
        let per_chunk = per_chunk?;
        let mut out = Vec::with_capacity(per_chunk.iter().map(Vec::len).sum());
        for c in per_chunk {
            out.extend(c);
        }
        out
    };

    res.sort_by(|a, b| {
        a.page_num
            .cmp(&b.page_num)
            .then_with(|| b.order_y.cmp(&a.order_y))
            .then_with(|| a.x.cmp(&b.x))
    });
    assign_hierarchy(&mut res);
    Ok(res)
}

// ---- AuroraPrime ----------------------------------------------------------

fn aurora_prime_extract(pages: &[ExtractedPage]) -> Result<Vec<ExtractedAnnotation>, String> {
    let mut res = map_pages_parallel(pages, aurora_prime_extract_page)?;
    assign_hierarchy(&mut res);
    Ok(res)
}

fn aurora_prime_extract_page(page: &ExtractedPage) -> Vec<ExtractedAnnotation> {
    let mut res = Vec::new();
    {
        let mut line_tops = Vec::new();
        let mut seen_lines = HashSet::new();
        let mut box_tops = Vec::new();
        let mut seen_boxes = HashSet::new();

        for path in &page.paths {
            let h = path.height();
            let w = path.width();
            if h < 0.55 && path.left < 60.0 {
                let key = path.top.to_bits();
                if seen_lines.insert(key) {
                    line_tops.push(path.top);
                }
            } else if h > 1.0 && path.left > 60.0 && w > 1.0 {
                let key = path.top as i32;
                if seen_boxes.insert(key) {
                    box_tops.push(key);
                }
            }
        }
        if line_tops.is_empty() {
            return res;
        }
        line_tops.sort_by(|a, b| b.total_cmp(a));
        line_tops.insert(0, 1000.0);
        box_tops.sort_by(|a, b| b.cmp(a));

        let big_letters: Vec<PdfLetter> = page
            .letters
            .iter()
            .filter(|o| o.font_size > 18.0)
            .cloned()
            .collect();
        let words = extract_words(&big_letters);

        for (i, pair) in line_tops.windows(2).enumerate() {
            let (upper, lower) = (pair[0], pair[1]);
            let band: Vec<Word> = words
                .iter()
                .filter(|w| w.bbox.top <= upper && w.bbox.bottom >= lower)
                .cloned()
                .collect();
            let lefts: Vec<Word> = band.iter().filter(|w| w.bbox.left < 225.0).cloned().collect();
            let rights: Vec<Word> = band.iter().filter(|w| w.bbox.left >= 225.0).cloned().collect();

            for tb in order_reading(docstrum_blocks(&lefts, None, "\n")) {
                if tb.bbox.top > 775.0 {
                    continue;
                }
                let text = tb
                    .text
                    .split(['\r', '\n'])
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                res.push(ExtractedAnnotation {
                    form_name: None,
                    page_num: page.number,
                    kind: if i == 0 { "Header" } else { "Variable" }.to_owned(),
                    text,
                    x: tb.bbox.right as i32,
                    y: tb.bbox.bottom as i32,
                    order_y: 0,
                });
            }

            let mut ints: Vec<i32> = box_tops
                .iter()
                .copied()
                .filter(|&o| (o as f64) <= upper && (o as f64) >= lower)
                .collect();
            ints.push(0);
            for bp in ints.windows(2) {
                let bu = (bp[0] + 5) as f64;
                let bl = (bp[1] + 5) as f64;
                let val_words: Vec<Word> = rights
                    .iter()
                    .filter(|w| w.bbox.top <= bu && w.bbox.bottom >= bl)
                    .cloned()
                    .collect();
                let lines = docstrum_lines(&val_words, None);
                if lines.is_empty() {
                    continue;
                }
                let block = TextBlock::from_lines(lines, "\n");
                res.push(ExtractedAnnotation {
                    form_name: None,
                    page_num: page.number,
                    kind: "Value".to_owned(),
                    text: block.text.replace(['\r', '\n'], " "),
                    x: block.bbox.right as i32,
                    y: block.bbox.bottom as i32,
                    order_y: 0,
                });
            }
        }
    }
    res
}

// ---- Taimei ---------------------------------------------------------------

#[derive(Clone, Debug)]
struct TaimeiLetter {
    text: String,
    left: f64,
    right: f64,
    bottom: f64,
    baseline: f64,
    size: f64,
}

struct TaimeiRow {
    baseline: f64,
    letters: Vec<TaimeiLetter>,
}

struct TaimeiForm {
    number: i32,
    title: String,
    title_bottom: f64,
    title_right: f64,
    rows: Vec<TaimeiRow>,
}

struct TaimeiChunk {
    text: String,
    bottom: f64,
    right: f64,
    is_option: bool,
}

fn taimei_extract(pages: &[ExtractedPage]) -> Vec<ExtractedAnnotation> {
    let mut res = Vec::new();
    let parsed_pages: Vec<(i32, Vec<TaimeiLetter>)> = pages
        .iter()
        .map(|p| {
            let ls = p
                .letters
                .iter()
                .map(|l| TaimeiLetter {
                    text: l.value.clone(),
                    left: l.left,
                    right: l.right,
                    bottom: l.bottom,
                    baseline: l.baseline_y,
                    size: (l.font_size * 10.0).round() / 10.0,
                })
                .collect();
            (p.number, ls)
        })
        .collect();

    if parsed_pages.is_empty() {
        return res;
    }

    let mut counts: BTreeMap<i64, (f64, usize)> = BTreeMap::new();
    for (_, ls) in &parsed_pages {
        for l in ls {
            if !l.text.trim().is_empty() {
                let key = (l.size * 10.0).round() as i64;
                counts.entry(key).and_modify(|e| e.1 += 1).or_insert((l.size, 1));
            }
        }
    }
    let Some(&(body_size, _)) = counts.values().max_by_key(|e| e.1) else {
        return res;
    };
    let Some(&(title_size, _)) = counts
        .values()
        .filter(|e| e.0 > body_size)
        .max_by_key(|e| e.1)
    else {
        return res;
    };

    let mut forms = Vec::new();
    for (number, letters) in &parsed_pages {
        let title_letters: Vec<&TaimeiLetter> = letters.iter().filter(|l| (l.size - title_size).abs() < 0.05).collect();
        let body_letters: Vec<&TaimeiLetter> = letters.iter().filter(|l| (l.size - body_size).abs() < 0.05).collect();
        if title_letters.is_empty() || body_letters.is_empty() {
            continue;
        }
        let title_baseline = title_letters.iter().map(|l| l.baseline).fold(f64::NEG_INFINITY, f64::max);
        let mut title_line: Vec<&TaimeiLetter> = title_letters
            .into_iter()
            .filter(|l| (l.baseline - title_baseline).abs() <= 2.0)
            .collect();
        title_line.sort_by(|a, b| a.left.total_cmp(&b.left));
        let title = title_line.iter().map(|l| l.text.as_str()).collect::<String>().trim().to_owned();
        let title_bottom = title_line
            .iter()
            .filter(|l| !l.text.trim().is_empty())
            .map(|l| l.bottom)
            .reduce(f64::min)
            .unwrap_or(0.0);
        let title_right = title_line.iter().map(|l| l.right).fold(0.0_f64, f64::max);

        let mut ordered: Vec<TaimeiLetter> = body_letters.into_iter().cloned().collect();
        ordered.sort_by(|a, b| b.baseline.total_cmp(&a.baseline).then_with(|| a.left.total_cmp(&b.left)));
        let mut rows: Vec<TaimeiRow> = Vec::new();
        for l in ordered {
            if let Some(last) = rows.last_mut().filter(|r| (r.baseline - l.baseline).abs() <= 2.0) {
                last.letters.push(l);
            } else {
                rows.push(TaimeiRow { baseline: l.baseline, letters: vec![l] });
            }
        }
        rows.retain(|r| r.letters.iter().any(|l| !l.text.trim().is_empty()));
        forms.push(TaimeiForm { number: *number, title, title_bottom, title_right, rows });
    }

    if forms.is_empty() {
        return res;
    }

    let question_threshold = taimei_question_threshold(&forms);
    let label_boundary = taimei_label_boundary(&forms);
    let mut prev_form_title: Option<String> = None;

    for form in &forms {
        let same_or_continuation = prev_form_title
            .as_deref()
            .is_some_and(|prev| form.title.is_empty() || prev == form.title);
        res.push(ExtractedAnnotation {
            form_name: None,
            page_num: form.number,
            kind: "Header".to_owned(),
            text: form.title.clone(),
            x: form.title_right as i32,
            y: form.title_bottom as i32,
            order_y: 0,
        });

        let mut label_parts: Vec<String> = Vec::new();
        let mut value_lines: Vec<Vec<TaimeiLetter>> = Vec::new();
        let mut label_bottom = f64::INFINITY;
        let mut label_right = 0.0_f64;
        let mut question_index = 0usize;

        let flush = |res: &mut Vec<ExtractedAnnotation>,
                     label_parts: &mut Vec<String>,
                     value_lines: &mut Vec<Vec<TaimeiLetter>>,
                     label_bottom: &mut f64,
                     label_right: &mut f64,
                     question_index: &mut usize| {
            let label_text = join_taimei_parts(label_parts.iter().map(String::as_str));
            let chunks = taimei_value_chunks(value_lines);
            if !label_text.is_empty() {
                res.push(ExtractedAnnotation {
                    form_name: None,
                    page_num: form.number,
                    kind: "Variable".to_owned(),
                    text: label_text,
                    x: *label_right as i32,
                    y: if label_bottom.is_finite() { *label_bottom as i32 } else { 0 },
                    order_y: 0,
                });
                for c in chunks {
                    res.push(ExtractedAnnotation {
                        form_name: None,
                        page_num: form.number,
                        kind: "Value".to_owned(),
                        text: c.text,
                        x: c.right as i32,
                        y: c.bottom as i32,
                        order_y: 0,
                    });
                }
            } else if !chunks.is_empty() {
                let merge = *question_index == 0
                    && same_or_continuation
                    && chunks.len() == 1
                    && !chunks[0].is_option
                    && res.iter().rev().find(|a| a.kind != "Header").is_some_and(|a| a.kind == "Value");
                if merge {
                    if let Some(prev) = res.iter_mut().rev().find(|a| a.kind != "Header") {
                        prev.text = join_taimei_parts([prev.text.as_str(), chunks[0].text.as_str()]);
                    }
                } else {
                    for c in chunks {
                        res.push(ExtractedAnnotation {
                            form_name: None,
                            page_num: form.number,
                            kind: "Value".to_owned(),
                            text: c.text,
                            x: c.right as i32,
                            y: c.bottom as i32,
                            order_y: 0,
                        });
                    }
                }
            }
            *question_index += 1;
            label_parts.clear();
            value_lines.clear();
            *label_bottom = f64::INFINITY;
            *label_right = 0.0;
        };

        let mut prev_baseline: Option<f64> = None;
        for row in &form.rows {
            if prev_baseline.is_some_and(|pb| pb - row.baseline > question_threshold) {
                flush(&mut res, &mut label_parts, &mut value_lines, &mut label_bottom, &mut label_right, &mut question_index);
            }
            prev_baseline = Some(row.baseline);

            let mut lbl: Vec<TaimeiLetter> = row.letters.iter().filter(|l| l.left < label_boundary).cloned().collect();
            lbl.sort_by(|a, b| a.left.total_cmp(&b.left));
            let mut val: Vec<TaimeiLetter> = row.letters.iter().filter(|l| l.left >= label_boundary).cloned().collect();
            val.sort_by(|a, b| a.left.total_cmp(&b.left));

            let lbl_text = lbl.iter().map(|l| l.text.as_str()).collect::<String>().trim().to_owned();
            let val_text = val.iter().map(|l| l.text.as_str()).collect::<String>().trim().to_owned();
            if !lbl_text.is_empty() {
                label_parts.push(lbl_text);
                for l in &lbl {
                    if !l.text.trim().is_empty() {
                        label_bottom = label_bottom.min(l.bottom);
                    }
                    label_right = label_right.max(l.right);
                }
            }
            if !val_text.is_empty() {
                value_lines.push(val);
            }
        }
        flush(&mut res, &mut label_parts, &mut value_lines, &mut label_bottom, &mut label_right, &mut question_index);
        prev_form_title = Some(form.title.clone());
    }

    assign_hierarchy(&mut res);
    res
}

fn taimei_question_threshold(forms: &[TaimeiForm]) -> f64 {
    let mut gaps = Vec::new();
    for form in forms {
        for pair in form.rows.windows(2) {
            let g = pair[0].baseline - pair[1].baseline;
            if g > 0.5 && g < 60.0 {
                gaps.push((g * 10.0).round() / 10.0);
            }
        }
    }
    if gaps.is_empty() {
        return 20.0;
    }
    gaps.sort_by(f64::total_cmp);
    let mut clusters: Vec<(f64, f64, usize)> = Vec::new();
    for g in &gaps {
        if let Some(last) = clusters.last_mut().filter(|c| g - c.0 <= 1.0) {
            last.1 += *g;
            last.2 += 1;
        } else {
            clusters.push((*g, *g, 1));
        }
    }
    let min_count = (gaps.len() / 100).max(10);
    let significant: Vec<_> = clusters.iter().filter(|c| c.2 >= min_count).collect();
    if significant.len() >= 2 {
        return (significant[0].1 / significant[0].2 as f64 + significant[1].1 / significant[1].2 as f64) * 0.5;
    }
    let pitch_c = clusters
        .iter()
        .max_by(|a, b| a.2.cmp(&b.2).then_with(|| b.0.total_cmp(&a.0)))
        .unwrap();
    let pitch = pitch_c.1 / pitch_c.2 as f64;
    if let Some(next) = clusters.iter().filter(|c| c.0 > pitch + 0.5).min_by(|a, b| a.0.total_cmp(&b.0)) {
        (pitch + next.1 / next.2 as f64) * 0.5
    } else {
        pitch * 1.15
    }
}

fn taimei_label_boundary(forms: &[TaimeiForm]) -> f64 {
    let mut starts = Vec::new();
    for form in forms {
        for row in &form.rows {
            if let Some(min_l) = row
                .letters
                .iter()
                .filter(|l| !l.text.trim().is_empty())
                .map(|l| l.left)
                .reduce(f64::min)
            {
                starts.push(min_l);
            }
        }
    }
    if starts.is_empty() {
        return f64::MAX;
    }
    starts.sort_by(f64::total_cmp);
    let mut clusters: Vec<(f64, f64, usize)> = Vec::new();
    for s in &starts {
        if let Some(last) = clusters.last_mut().filter(|c| s - c.1 <= 2.0) {
            last.1 = *s;
            last.2 += 1;
        } else {
            clusters.push((*s, *s, 1));
        }
    }
    let min_count = (starts.len() / 100).max(10);
    let significant: Vec<_> = clusters.iter().filter(|c| c.2 >= min_count).collect();
    if significant.len() < 2 {
        return significant.first().map_or(f64::MAX, |c| c.1 + 2.0);
    }
    significant[1].0 - 2.0
}

fn join_taimei_parts<'a>(parts: impl IntoIterator<Item = &'a str>) -> String {
    let mut result = String::new();
    for raw in parts {
        let part = raw.trim();
        if part.is_empty() {
            continue;
        }
        if result.is_empty() {
            result.push_str(part);
        } else if result.chars().last().is_some_and(|c| c.is_ascii_alphanumeric())
            && part.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        {
            result.push(' ');
            result.push_str(part);
        } else {
            result.push_str(part);
        }
    }
    result
}

fn taimei_value_chunks(lines: &[Vec<TaimeiLetter>]) -> Vec<TaimeiChunk> {
    let mut chunks = Vec::new();
    let mut cur: Vec<(usize, &TaimeiLetter)> = Vec::new();
    let mut is_option = false;

    let close = |chunks: &mut Vec<TaimeiChunk>, cur: &mut Vec<(usize, &TaimeiLetter)>, is_option: bool| {
        if cur.is_empty() {
            return;
        }
        let mut parts: Vec<String> = Vec::new();
        let mut last_line: Option<usize> = None;
        for &(ln, l) in cur.iter() {
            if last_line == Some(ln) {
                parts.last_mut().unwrap().push_str(&l.text);
            } else {
                parts.push(l.text.clone());
                last_line = Some(ln);
            }
        }
        let text = strip_taimei_placeholder(&join_taimei_parts(parts.iter().map(String::as_str)));
        if !text.is_empty() {
            let bottom = cur
                .iter()
                .filter(|(_, l)| !l.text.trim().is_empty())
                .map(|(_, l)| l.bottom)
                .reduce(f64::min)
                .unwrap_or(0.0);
            let right = cur.iter().map(|(_, l)| l.right).fold(0.0_f64, f64::max);
            chunks.push(TaimeiChunk { text, bottom, right, is_option });
        }
        cur.clear();
    };

    for (ln, line) in lines.iter().enumerate() {
        for l in line {
            if matches!(l.text.as_str(), "○" | "●" | "◯" | "〇") {
                close(&mut chunks, &mut cur, is_option);
                is_option = true;
                continue;
            }
            cur.push((ln, l));
        }
    }
    close(&mut chunks, &mut cur, is_option);
    chunks
}

fn strip_taimei_placeholder(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut run = 0usize;
    for c in text.chars() {
        if c == '_' {
            run += 1;
            continue;
        }
        if run == 1 {
            out.push('_');
        }
        run = 0;
        out.push(c);
    }
    if run == 1 {
        out.push('_');
    }
    out.trim().to_owned()
}

// ---- Clinflash ------------------------------------------------------------

#[derive(Clone, Debug)]
struct ClinWord {
    text: String,
    left: f64,
    right: f64,
    top: f64,
    bottom: f64,
}

fn clinflash_extract(pages: &[ExtractedPage]) -> Result<Vec<ExtractedAnnotation>, String> {
    map_pages_parallel(pages, clinflash_extract_page)
}

fn clinflash_extract_page(page: &ExtractedPage) -> Vec<ExtractedAnnotation> {
    let mut res = Vec::new();
    {
        let page_width = page.width;
        const FOOTER_Y: f64 = 34.0;

        let mut title_bar: Option<PdfPathRect> = None;
        let mut band_rects = Vec::new();
        let mut cell_rects = Vec::new();
        for p in &page.paths {
            let (w, h) = (p.width(), p.height());
            if w >= page_width * 0.8 {
                if p.is_filled && (10.0..=45.0).contains(&h) {
                    if title_bar.is_none_or(|tb| w > tb.width()) {
                        title_bar = Some(*p);
                    }
                } else if !p.is_filled && h > 1.0 && p.bottom > FOOTER_Y {
                    band_rects.push(*p);
                }
                continue;
            }
            if w >= 6.0 && h >= 4.0 {
                cell_rects.push(*p);
            }
        }
        let Some(bar) = title_bar else { return res; };

        let filtered_letters: Vec<PdfLetter> = page
            .letters
            .iter()
            .filter(|l| !(l.value == "*" && l.fill_rgb.0 > 0.9 && l.fill_rgb.1 < 0.1 && l.fill_rgb.2 < 0.1))
            .cloned()
            .collect();
        let words: Vec<ClinWord> = extract_words(&filtered_letters)
            .into_iter()
            .filter(|w| !w.text.trim().is_empty() && w.bbox.bottom > FOOTER_Y)
            .map(|w| ClinWord {
                text: w.text,
                left: w.bbox.left,
                right: w.bbox.right,
                top: w.bbox.top,
                bottom: w.bbox.bottom,
            })
            .collect();
        if words.is_empty() {
            return res;
        }

        let title_words: Vec<&ClinWord> = words
            .iter()
            .filter(|w| w.top <= bar.top + 0.6 && w.bottom >= bar.bottom - 0.6)
            .collect();
        let form_name = join_clin_lines(&title_words);
        res.push(ExtractedAnnotation {
            form_name: Some(form_name.clone()),
            page_num: page.number,
            kind: "Header".to_owned(),
            text: form_name.clone(),
            x: title_words.iter().map(|w| w.right).reduce(f64::max).unwrap_or(bar.right) as i32,
            y: title_words.iter().map(|w| w.bottom).reduce(f64::min).unwrap_or(bar.bottom) as i32,
            order_y: 0,
        });

        let right_thresh = page_width * 0.5;
        let first_right = words
            .iter()
            .filter(|w| w.top <= bar.bottom + 0.6 && w.left >= right_thresh)
            .map(|w| w.left)
            .reduce(f64::min)
            .unwrap_or(right_thresh);
        let split_x = first_right - 3.0;

        let mut seen_bands = HashSet::new();
        let mut bands: Vec<PdfPathRect> = band_rects
            .into_iter()
            .filter(|b| b.top <= bar.bottom + 0.6)
            .filter(|b| !((b.top - bar.top).abs() < 1.0 && (b.bottom - bar.bottom).abs() < 1.0))
            .filter(|b| seen_bands.insert((b.top.round() as i32, b.bottom.round() as i32)))
            .collect();
        bands.sort_by(|a, b| b.top.total_cmp(&a.top));

        for band in bands {
            let band_words: Vec<&ClinWord> = words
                .iter()
                .filter(|w| {
                    let mid = (w.top + w.bottom) * 0.5;
                    mid >= band.bottom - 0.6 && mid <= band.top + 0.6
                })
                .collect();
            if band_words.is_empty() {
                continue;
            }

            let mut seen_cells = HashSet::new();
            let band_cells: Vec<PdfPathRect> = cell_rects
                .iter()
                .copied()
                .filter(|c| {
                    let mid = (c.top + c.bottom) * 0.5;
                    mid >= band.bottom - 1.0 && mid <= band.top + 1.0
                })
                .filter(|c| {
                    seen_cells.insert((
                        c.left.round() as i32,
                        c.right.round() as i32,
                        c.top.round() as i32,
                        c.bottom.round() as i32,
                    ))
                })
                .collect();

            let mut top_counts: std::collections::HashMap<i32, usize> = std::collections::HashMap::new();
            for c in &band_cells {
                *top_counts.entry(c.top.round() as i32).or_default() += 1;
            }
            if top_counts.values().any(|&cnt| cnt >= 3) {
                append_clin_table(&mut res, page.number, &form_name, &band_cells, &band_words);
                continue;
            }

            let cell_rows = group_clin_cell_rows(&band_cells);
            if cell_rows.len() >= 2 {
                append_clin_cell_rows(&mut res, page.number, &form_name, &cell_rows, &band_words, split_x);
                continue;
            }

            let full_text = join_clin_lines(&band_words);
            if is_clin_codelist(&full_text) {
                let mut cur_idx: Option<usize> = None;
                for line in group_clin_lines(&band_words) {
                    let text = join_clin_line(&line);
                    if text.is_empty() {
                        continue;
                    }
                    if let Some(ci) = cur_idx.filter(|_| !is_clin_codelist_start(&text)) {
                        let a = &mut res[ci];
                        if a.text.ends_with('-') {
                            a.text.push_str(&text);
                        } else {
                            a.text.push(' ');
                            a.text.push_str(&text);
                        }
                        a.x = a.x.max(line.iter().map(|w| w.right).reduce(f64::max).unwrap_or(0.0) as i32);
                        if let Some(line_bottom) = line.iter().map(|w| w.bottom).reduce(f64::min) {
                            a.y = a.y.min(line_bottom as i32);
                        }
                        continue;
                    }
                    cur_idx = Some(res.len());
                    res.push(ExtractedAnnotation {
                        form_name: Some(form_name.clone()),
                        page_num: page.number,
                        kind: "CodeList".to_owned(),
                        text,
                        x: line.iter().map(|w| w.right).reduce(f64::max).unwrap_or(0.0) as i32,
                        y: line.iter().map(|w| w.bottom).reduce(f64::min).unwrap_or(0.0) as i32,
                        order_y: 0,
                    });
                }
                continue;
            }

            let label_words: Vec<&ClinWord> = band_words.iter().copied().filter(|w| w.left < split_x).collect();
            let value_words: Vec<&ClinWord> = band_words.iter().copied().filter(|w| w.left >= split_x).collect();
            let label = join_clin_lines(&label_words);
            if !label.is_empty() && !label.trim().eq_ignore_ascii_case("Logline") {
                res.push(ExtractedAnnotation {
                    form_name: Some(form_name.clone()),
                    page_num: page.number,
                    kind: "Variable".to_owned(),
                    text: label,
                    x: label_words.iter().map(|w| w.right).reduce(f64::max).unwrap_or(0.0) as i32,
                    y: label_words.iter().map(|w| w.bottom).reduce(f64::min).unwrap_or(0.0) as i32,
                    order_y: 0,
                });
            }
            for line in group_clin_lines(&value_words) {
                for (text, right, bottom) in split_clin_chunks(&line) {
                    res.push(ExtractedAnnotation {
                        form_name: Some(form_name.clone()),
                        page_num: page.number,
                        kind: "Value".to_owned(),
                        text,
                        x: right as i32,
                        y: bottom as i32,
                        order_y: 0,
                    });
                }
            }
        }
    }
    res
}

fn group_clin_cell_rows(cells: &[PdfPathRect]) -> Vec<Vec<PdfPathRect>> {
    let mut map: BTreeMap<(i32, i32), Vec<PdfPathRect>> = BTreeMap::new();
    for &c in cells {
        map.entry((c.top.round() as i32, c.bottom.round() as i32))
            .or_default()
            .push(c);
    }
    let mut rows: Vec<Vec<PdfPathRect>> = map
        .into_values()
        .map(|mut r| {
            r.sort_by(|a, b| a.left.total_cmp(&b.left));
            r
        })
        .collect();
    rows.sort_by(|a, b| b[0].top.total_cmp(&a[0].top));
    rows
}

fn append_clin_table(
    res: &mut Vec<ExtractedAnnotation>,
    page_num: i32,
    form_name: &str,
    cells: &[PdfPathRect],
    band_words: &[&ClinWord],
) {
    let rows = group_clin_cell_rows(cells);
    if rows.is_empty() {
        return;
    }
    for cell in &rows[0] {
        let cw: Vec<&ClinWord> = band_words.iter().copied().filter(|w| clin_in_cell(w, *cell)).collect();
        let text = join_clin_lines(&cw);
        if text.is_empty() || text.trim().eq_ignore_ascii_case("Logline") {
            continue;
        }
        res.push(ExtractedAnnotation {
            form_name: Some(form_name.to_owned()),
            page_num,
            kind: "Variable".to_owned(),
            text,
            x: cell.right as i32,
            y: cw.iter().map(|w| w.bottom).reduce(f64::min).unwrap_or(cell.bottom) as i32,
            order_y: 0,
        });
    }
    for row in rows.iter().skip(1) {
        for cell in row {
            let cw: Vec<&ClinWord> = band_words.iter().copied().filter(|w| clin_in_cell(w, *cell)).collect();
            let text = join_clin_lines(&cw);
            if text.is_empty() || is_clin_add_line_chrome(&text) {
                continue;
            }
            res.push(ExtractedAnnotation {
                form_name: Some(form_name.to_owned()),
                page_num,
                kind: "Value".to_owned(),
                text,
                x: cell.right as i32,
                y: cw.iter().map(|w| w.bottom).reduce(f64::min).unwrap_or(cell.bottom) as i32,
                order_y: 0,
            });
        }
    }
}

fn append_clin_cell_rows(
    res: &mut Vec<ExtractedAnnotation>,
    page_num: i32,
    form_name: &str,
    rows: &[Vec<PdfPathRect>],
    band_words: &[&ClinWord],
    split_x: f64,
) {
    for cells in rows {
        let top = cells.iter().map(|c| c.top).fold(f64::NEG_INFINITY, f64::max);
        let bottom = cells.iter().map(|c| c.bottom).fold(f64::INFINITY, f64::min);
        let row_words: Vec<&ClinWord> = band_words
            .iter()
            .copied()
            .filter(|w| {
                let mid = (w.top + w.bottom) * 0.5;
                mid >= bottom - 0.6 && mid <= top + 0.6
            })
            .collect();
        if row_words.is_empty() {
            continue;
        }
        let label_words: Vec<&ClinWord> = row_words.iter().copied().filter(|w| w.left < split_x).collect();
        let value_words: Vec<&ClinWord> = row_words.iter().copied().filter(|w| w.left >= split_x).collect();
        let label = join_clin_lines(&label_words);
        if !label.is_empty() && !label.trim().eq_ignore_ascii_case("Logline") {
            res.push(ExtractedAnnotation {
                form_name: Some(form_name.to_owned()),
                page_num,
                kind: "Variable".to_owned(),
                text: label,
                x: label_words.iter().map(|w| w.right).reduce(f64::max).unwrap_or(0.0) as i32,
                y: label_words.iter().map(|w| w.bottom).reduce(f64::min).unwrap_or(0.0) as i32,
                order_y: 0,
            });
        }
        for line in group_clin_lines(&value_words) {
            for (text, right, bottom) in split_clin_chunks(&line) {
                res.push(ExtractedAnnotation {
                    form_name: Some(form_name.to_owned()),
                    page_num,
                    kind: "Value".to_owned(),
                    text,
                    x: right as i32,
                    y: bottom as i32,
                    order_y: 0,
                });
            }
        }
    }
}

fn clin_in_cell(w: &ClinWord, c: PdfPathRect) -> bool {
    let mx = (w.left + w.right) * 0.5;
    let my = (w.top + w.bottom) * 0.5;
    mx >= c.left - 0.6 && mx <= c.right + 0.6 && my >= c.bottom - 0.6 && my <= c.top + 0.6
}

fn is_clin_option_marker(text: &str) -> bool {
    let mut chars = text.chars();
    matches!(
        (chars.next(), chars.next()),
        (Some('\u{25CB}' | '\u{25CF}' | '\u{25EF}' | '\u{3007}' | '\u{25A1}' | '\u{25A0}' | '\u{2610}' | '\u{2611}'), None)
    )
}

fn is_clin_add_line_chrome(text: &str) -> bool {
    let compact: String = text.chars().filter(|c| *c != '+' && !c.is_whitespace()).collect();
    compact.eq_ignore_ascii_case("Abletoaddlines")
}

fn is_clin_codelist(text: &str) -> bool {
    static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\)\s*:\s*\d+\s*-").unwrap());
    RE.is_match(text)
}

fn is_clin_codelist_start(text: &str) -> bool {
    static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\)\s*:").unwrap());
    RE.is_match(text)
}

fn is_clin_placeholder(text: &str) -> bool {
    if text.contains("|_|") {
        return true;
    }
    let compact: String = text
        .chars()
        .filter(|c| !matches!(c, '_' | '|' | '/' | '-' | ':' | '.') && !c.is_whitespace())
        .collect();
    if compact.is_empty() {
        return true;
    }
    if !compact
        .chars()
        .all(|c| matches!(c.to_ascii_uppercase(), 'D' | 'M' | 'Y' | 'H' | 'S'))
    {
        return false;
    }
    // Avoid dropping legitimate short values like "M" (Male), "DM", "SD", "HD".
    // Only treat as placeholder when there are repeated mask characters (e.g. DD, MM, YYYY, HH:MM)
    // or at least two separator-delimited date/time tokens.
    let upper = text.to_ascii_uppercase();
    let has_repeated_token = ["DD", "MM", "YY", "HH", "SS"]
        .iter()
        .any(|tok| upper.contains(tok));
    if has_repeated_token {
        return true;
    }
    let sep_tokens = upper
        .split(|c: char| matches!(c, '/' | '-' | ':') || c.is_whitespace())
        .filter(|t| !t.is_empty())
        .count();
    sep_tokens >= 2 && compact.len() >= 2
}

fn group_clin_lines<'a>(words: &[&'a ClinWord]) -> Vec<Vec<&'a ClinWord>> {
    let mut ordered: Vec<&ClinWord> = words.to_vec();
    ordered.sort_by(|a, b| b.bottom.total_cmp(&a.bottom).then_with(|| a.left.total_cmp(&b.left)));
    let mut lines: Vec<Vec<&ClinWord>> = Vec::new();
    for w in ordered {
        if let Some(last) = lines.last_mut().filter(|l| (l[0].bottom - w.bottom).abs() <= 2.0) {
            last.push(w);
        } else {
            lines.push(vec![w]);
        }
    }
    lines
}

fn join_clin_lines(words: &[&ClinWord]) -> String {
    group_clin_lines(words)
        .into_iter()
        .map(|l| join_clin_line(&l))
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn join_clin_line(words: &[&ClinWord]) -> String {
    static WS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());
    let mut sorted: Vec<&ClinWord> = words.to_vec();
    sorted.sort_by(|a, b| a.left.total_cmp(&b.left));
    let mut out = String::new();
    let mut prev_right = f64::NAN;
    for w in sorted {
        let t = w.text.trim();
        if t.is_empty() {
            continue;
        }
        if !out.is_empty() && !prev_right.is_nan() && w.left - prev_right > 0.6 && !out.ends_with(' ') {
            out.push(' ');
        }
        out.push_str(t);
        prev_right = w.right;
    }
    WS.replace_all(&out, " ").trim().to_owned()
}

fn split_clin_chunks(line: &[&ClinWord]) -> Vec<(String, f64, f64)> {
    let mut sorted: Vec<&ClinWord> = line.to_vec();
    sorted.sort_by(|a, b| a.left.total_cmp(&b.left));
    let mut chunks = Vec::new();
    let mut cur: Vec<&ClinWord> = Vec::new();

    let flush = |chunks: &mut Vec<(String, f64, f64)>, cur: &mut Vec<&ClinWord>| {
        if cur.is_empty() {
            return;
        }
        let text = join_clin_line(cur);
        if !text.is_empty() && !is_clin_placeholder(&text) && !is_clin_add_line_chrome(&text) {
            let right = cur.iter().map(|w| w.right).reduce(f64::max).unwrap_or(0.0);
            let bottom = cur.iter().map(|w| w.bottom).reduce(f64::min).unwrap_or(0.0);
            chunks.push((text, right, bottom));
        }
        cur.clear();
    };

    for w in sorted {
        if is_clin_option_marker(&w.text) {
            flush(&mut chunks, &mut cur);
            continue;
        }
        cur.push(w);
    }
    flush(&mut chunks, &mut cur);
    chunks
}

#[cfg(test)]
mod tests {
    use super::{extract_words, PdfLetter};

    fn letter(ch: &str, left: f64, bottom: f64, w: f64, h: f64) -> PdfLetter {
        PdfLetter {
            value: ch.to_owned(),
            left,
            right: left + w,
            bottom,
            top: bottom + h,
            baseline_y: bottom,
            font_size: h,
            font_name: "Arial".to_owned(),
            fill_rgb: (0.0, 0.0, 0.0),
        }
    }

    #[test]
    fn extract_words_groups_same_line_and_separates_lines() {
        let letters = vec![
            letter("A", 10., 100., 6., 10.),
            letter("B", 16.5, 100., 6., 10.),
            letter("C", 40., 100., 6., 10.),
            letter("X", 10., 80., 6., 10.),
            letter("Y", 16.2, 80., 6., 10.),
        ];
        let mut words: Vec<String> = extract_words(&letters).into_iter().map(|w| w.text).collect();
        words.sort();
        assert_eq!(words, vec!["AB", "C", "XY"]);
    }

    fn push_text(out: &mut Vec<PdfLetter>, s: &str, start_x: f64, bottom: f64, char_w: f64, font_size: f64) {
        let mut x = start_x;
        for ch in s.chars() {
            out.push(PdfLetter {
                value: ch.to_string(),
                left: x,
                right: x + char_w,
                bottom,
                top: bottom + font_size,
                baseline_y: bottom,
                font_size,
                font_name: "Arial".to_owned(),
                fill_rgb: (0.0, 0.0, 0.0),
            });
            x += char_w + 0.3;
        }
    }

    fn rect_path(left: f64, right: f64, bottom: f64, top: f64, is_filled: bool) -> super::PdfPathRect {
        super::PdfPathRect { left, right, bottom, top, is_filled, is_stroked: !is_filled }
    }

    #[test]
    fn viedoc_uses_text_bottom_for_y() {
        let mut letters = Vec::new();
        push_text(&mut letters, "DM", 40., 700., 12., 24.);
        push_text(&mut letters, "Age", 40., 640., 8., 16.);
        push_text(&mut letters, "Years", 240., 630., 7., 14.);
        let page = super::ExtractedPage { number: 1, width: 600., height: 800., letters, paths: Vec::new() };
        let res = super::viedoc_extract(&[page]).unwrap();
        assert_eq!(res.len(), 3);
        let hdr = res.iter().find(|a| a.kind == "Header").unwrap();
        let var = res.iter().find(|a| a.kind == "Variable").unwrap();
        let val = res.iter().find(|a| a.kind == "Value").unwrap();
        assert_eq!(hdr.y, 700);
        assert_eq!(var.y, 640);
        assert_eq!(val.y, 630);
    }

    #[test]
    fn aurora_prime_uses_text_bottom_for_y() {
        let mut letters = Vec::new();
        push_text(&mut letters, "Demo", 40., 720., 9., 20.);
        push_text(&mut letters, "Sex", 40., 640., 9., 20.);
        push_text(&mut letters, "Male", 260., 635., 9., 20.);
        let paths = vec![
            rect_path(20., 580., 700., 700.2, false),
            rect_path(20., 580., 600., 600.2, false),
            rect_path(250., 360., 625., 665., false),
        ];
        let page = super::ExtractedPage { number: 1, width: 600., height: 800., letters, paths };
        let res = super::aurora_prime_extract(&[page]).unwrap();
        let hdr = res.iter().find(|a| a.kind == "Header").unwrap();
        let var = res.iter().find(|a| a.kind == "Variable").unwrap();
        let val = res.iter().find(|a| a.kind == "Value").unwrap();
        assert_eq!(hdr.y, 720);
        assert_eq!(var.y, 640);
        assert_eq!(val.y, 635);
    }

    #[test]
    fn taimei_uses_text_bottom_and_ignores_blank_zero_bottom() {
        let mut letters = Vec::new();
        push_text(&mut letters, "Title", 40., 700., 8., 16.);
        // Whitespace with bottom = 0.0 must not pull down the computed bottom.
        letters.push(PdfLetter {
            value: " ".to_owned(),
            left: 85.,
            right: 89.,
            bottom: 0.,
            top: 16.,
            baseline_y: 700.,
            font_size: 16.,
            font_name: "Arial".to_owned(),
            fill_rgb: (0.0, 0.0, 0.0),
        });
        push_text(&mut letters, "Label", 40., 640., 5., 10.);
        letters.push(PdfLetter {
            value: " ".to_owned(),
            left: 70.,
            right: 73.,
            bottom: 0.,
            top: 10.,
            baseline_y: 640.,
            font_size: 10.,
            font_name: "Arial".to_owned(),
            fill_rgb: (0.0, 0.0, 0.0),
        });
        push_text(&mut letters, "Yes", 260., 638., 5., 10.);
        // Populate enough rows at both column starts so taimei_label_boundary detects two columns.
        for i in 0..10 {
            let y_lbl = 600. - (i as f64) * 30.;
            let y_val = y_lbl - 12.;
            push_text(&mut letters, "More", 40., y_lbl, 5., 10.);
            push_text(&mut letters, "Data", 260., y_val, 5., 10.);
        }
        let page = super::ExtractedPage { number: 1, width: 600., height: 800., letters, paths: Vec::new() };
        let res = super::taimei_extract(&[page]);
        let hdr = res.iter().find(|a| a.kind == "Header").unwrap();
        let lbl = res.iter().find(|a| a.text == "Label").unwrap();
        let val = res.iter().find(|a| a.text == "Yes").unwrap();
        assert_eq!(hdr.y, 700);
        assert_eq!(lbl.y, 640);
        assert_eq!(val.y, 638);
    }

    #[test]
    fn clinflash_uses_text_bottom_for_header_band_table_and_codelist() {
        let mut letters = Vec::new();
        // Title bar text.
        push_text(&mut letters, "FormA", 40., 710., 6., 12.);
        // Normal band: variable on left, value on right.
        push_text(&mut letters, "VisitDate", 40., 660., 5., 10.);
        push_text(&mut letters, "Baseline", 340., 658., 5., 10.);
        // Table band: 3 header cells and 3 value cells.
        push_text(&mut letters, "Col1", 40., 570., 5., 10.);
        push_text(&mut letters, "Col2", 200., 570., 5., 10.);
        push_text(&mut letters, "Col3", 360., 570., 5., 10.);
        push_text(&mut letters, "Val1", 40., 540., 5., 10.);
        push_text(&mut letters, "Val2", 200., 540., 5., 10.);
        push_text(&mut letters, "Val3", 360., 540., 5., 10.);
        // Multi-line codelist band.
        push_text(&mut letters, "Code(X):1-One", 40., 480., 5., 10.);
        push_text(&mut letters, "continued", 40., 466., 5., 10.);

        let paths = vec![
            // Title bar
            rect_path(20., 580., 700., 730., true),
            // Normal band
            rect_path(20., 580., 640., 680., false),
            // Table band + cells
            rect_path(20., 580., 520., 600., false),
            rect_path(30., 180., 560., 590., false),
            rect_path(190., 340., 560., 590., false),
            rect_path(350., 500., 560., 590., false),
            rect_path(30., 180., 530., 560., false),
            rect_path(190., 340., 530., 560., false),
            rect_path(350., 500., 530., 560., false),
            // CodeList band
            rect_path(20., 580., 450., 500., false),
        ];

        let page = super::ExtractedPage { number: 1, width: 600., height: 800., letters, paths };
        let res = super::clinflash_extract(&[page]).unwrap();

        let hdr = res.iter().find(|a| a.kind == "Header").unwrap();
        assert_eq!(hdr.y, 710);

        let var = res.iter().find(|a| a.text == "VisitDate").unwrap();
        assert_eq!(var.y, 660);

        let val = res.iter().find(|a| a.text == "Baseline").unwrap();
        assert_eq!(val.y, 658);

        let col1 = res.iter().find(|a| a.text == "Col1").unwrap();
        let val1 = res.iter().find(|a| a.text == "Val1").unwrap();
        assert_eq!(col1.y, 570);
        assert_eq!(val1.y, 540);

        let cl = res.iter().find(|a| a.kind == "CodeList").unwrap();
        assert_eq!(cl.y, 466);
    }

    #[test]
    fn order_reading_is_total_and_handles_intransitive_triple() {
        let make_block = |name: &str, left: f64, top: f64| super::TextBlock {
            text: name.to_owned(),
            bbox: super::BBox { left, right: left + 10., bottom: top - 10., top },
        };
        let ordered = super::order_reading(vec![
            make_block("C", 50., 96.),
            make_block("A", 200., 100.),
            make_block("B", 100., 98.),
        ]);
        let names: Vec<&str> = ordered.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(names, vec!["B", "A", "C"]);
    }

    #[test]
    fn extract_words_keeps_narrow_letters_together() {
        let mut letters = Vec::new();
        let mut x = 10.0;
        for (ch, w) in [('i', 2.0), ('l', 2.0), ('l', 2.0), ('n', 6.0), ('e', 5.5), ('s', 5.0), ('s', 5.0)] {
            letters.push(letter(&ch.to_string(), x, 100., w, 12.));
            x += w + 0.2;
        }
        let words: Vec<String> = extract_words(&letters).into_iter().map(|w| w.text).collect();
        assert_eq!(words, vec!["illness"]);
    }

    #[test]
    fn peak_average_distance_handles_outliers_and_nan() {
        let avg = super::peak_average_distance(&[f64::NAN, -5.0, 10.0, 11.0, 1e9], 10);
        assert!(avg.is_some());
        assert!((avg.unwrap() - 10.5).abs() < 1e-6);
        assert_eq!(super::peak_average_distance(&[f64::NAN, f64::INFINITY], 10), None);
    }

    #[test]
    fn clin_placeholder_preserves_short_clinical_values() {
        assert!(!super::is_clin_placeholder("M"));
        assert!(!super::is_clin_placeholder("DM"));
        assert!(!super::is_clin_placeholder("SD"));
        assert!(!super::is_clin_placeholder("HD"));
        assert!(super::is_clin_placeholder("YYYY-MM-DD"));
        assert!(super::is_clin_placeholder("HH:MM"));
        assert!(super::is_clin_placeholder("___"));
        assert!(super::is_clin_placeholder("|_|_|"));
    }

    #[test]
    fn viedoc_bold_header_is_not_mistaken_for_codelist() {
        let mut letters = Vec::new();
        push_text(&mut letters, "DM", 40., 700., 12., 24.);
        for l in &mut letters {
            l.font_name = "Arial-Bold".to_owned();
        }
        push_text(&mut letters, "Age", 40., 640., 8., 16.);
        let page = super::ExtractedPage { number: 1, width: 600., height: 800., letters, paths: Vec::new() };
        let res = super::viedoc_extract(&[page]).unwrap();
        assert!(res.iter().any(|a| a.kind == "Header" && a.text == "DM"));
        assert!(res.iter().any(|a| a.kind == "Variable" && a.text == "Age"));
    }

    #[test]
    fn bound_angle_180_handles_non_finite_and_boundaries() {
        assert_eq!(super::bound_angle_180(f64::NAN), 0.0);
        assert_eq!(super::bound_angle_180(f64::INFINITY), 0.0);
        assert_eq!(super::bound_angle_180(f64::NEG_INFINITY), 0.0);
        assert!((super::bound_angle_180(-180.0) - 180.0).abs() < 1e-9);
        assert!((super::bound_angle_180(540.0) - 180.0).abs() < 1e-9);
        assert!((super::bound_angle_180(-270.0) - 90.0).abs() < 1e-9);
    }

    #[test]
    fn rave_dedup_divider_lines_avoids_duplicate_variables() {
        let mut letters = Vec::new();
        push_text(&mut letters, "Form:DM", 40., 710., 8., 12.);
        // Variable sitting right on the middle divider line at top = 660.
        push_text(&mut letters, "Race", 40., 648., 8., 12.);
        let paths = vec![
            rect_path(20., 280., 700., 700., false),
            rect_path(20., 280., 660., 660., false),
            rect_path(20., 280., 660.2, 660.2, false),
            rect_path(20., 280., 600., 600., false),
        ];
        let page = super::ExtractedPage { number: 1, width: 600., height: 800., letters, paths };
        let res = super::rave_extract(&[page]).unwrap();
        let vars: Vec<_> = res.iter().filter(|a| a.kind == "Variable" && a.text == "Race").collect();
        assert_eq!(vars.len(), 1);
    }

    #[test]
    fn taimei_does_not_merge_continuation_across_different_form_titles() {
        let make_page = |number: i32, title: &str, left_label: Option<&str>, right_val: &str| {
            let mut letters = Vec::new();
            push_text(&mut letters, title, 40., 720., 8., 16.);
            if let Some(lbl) = left_label {
                push_text(&mut letters, lbl, 40., 660., 5., 10.);
            }
            push_text(&mut letters, right_val, 260., 660., 5., 10.);
            for i in 0..10 {
                let y_lbl = 600. - (i as f64) * 30.;
                let y_val = y_lbl - 12.;
                push_text(&mut letters, "Item", 40., y_lbl, 5., 10.);
                push_text(&mut letters, "Val", 260., y_val, 5., 10.);
            }
            super::ExtractedPage { number, width: 600., height: 800., letters, paths: Vec::new() }
        };
        let p1 = make_page(1, "FormA", Some("Q1"), "Part1");
        let p2 = make_page(2, "FormB", None, "Part2");
        let res = super::taimei_extract(&[p1, p2]);
        assert!(res.iter().any(|a| a.kind == "Value" && a.text == "Part1"));
        assert!(res.iter().any(|a| a.kind == "Value" && a.text == "Part2"));
        assert!(!res.iter().any(|a| a.text.contains("Part1") && a.text.contains("Part2")));
    }
}
