use std::{collections::{HashMap, HashSet}, sync::LazyLock};

use serde::{Deserialize, Serialize};

pub type Coord = [f64; 2];
pub const BASE_SCALE: f64 = 96.0 / 72.0;
pub const SHAPES: [&str; 6] = ["LeftBracket", "RightBracket", "TopBracket", "BottomBracket", "OpenArrow", "Rectangle"];
const COLORS: [&str; 4] = ["#FFBFFFFF", "#FFFFFF96", "#FF96FF96", "#FFFFBE9B"];

#[derive(Clone, Debug, Deserialize)]
pub struct Page {
    pub width: f64,
    pub height: f64,
    pub origin: Coord,
    pub right: Coord,
    pub bottom: Coord,
}

impl Page {
    pub fn to_pdf(&self, [x, y]: Coord) -> Coord {
        let (u, v) = (x / self.width, y / self.height);
        std::array::from_fn(|i| self.origin[i] + u * (self.right[i] - self.origin[i]) + v * (self.bottom[i] - self.origin[i]))
    }

    pub fn to_display(&self, [x, y]: Coord) -> Coord {
        let [a, c] = std::array::from_fn(|i| self.right[i] - self.origin[i]);
        let [b, d] = std::array::from_fn(|i| self.bottom[i] - self.origin[i]);
        let (x, y) = (x - self.origin[0], y - self.origin[1]);
        let det = a * d - b * c;
        [(x * d - y * b) * self.width / det, (y * a - x * c) * self.height / det]
    }

    pub fn display_box(&self, a: &Annotation) -> (Coord, Coord) {
        let [x1, y1] = self.to_display([a.pdf_x, a.pdf_y]);
        let [x2, y2] = self.to_display([a.pdf_x + a.width, a.pdf_y + a.height]);
        ([x1.min(x2), y1.min(y2)], [(x1 - x2).abs(), (y1 - y2).abs()])
    }

    pub fn clamp(&self, a: &mut Annotation) {
        let other: Coord = std::array::from_fn(|i| self.right[i] + self.bottom[i] - self.origin[i]);
        let limits = |axis| [self.origin[axis], self.right[axis], self.bottom[axis], other[axis]];
        let [xs, ys] = [limits(0), limits(1)];
        let range = |values: [f64; 4], size: f64| {
            let min = values.into_iter().fold(f64::INFINITY, f64::min);
            let max = values.into_iter().fold(f64::NEG_INFINITY, f64::max);
            (min, (max - size).max(min))
        };
        let (l, r) = range(xs, a.width);
        let (b, t) = range(ys, a.height);
        a.pdf_x = a.pdf_x.clamp(l, r);
        a.pdf_y = a.pdf_y.clamp(b, t);
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
pub enum Border { #[default] Solid, Dashed }
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
pub enum Horizontal { #[default] Left, Center, Right }
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
pub enum Vertical { #[default] Top, Center, Bottom }

// Flattened to match both worker models (no nested callout object on the wire).
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Callout {
    pub callout_enabled: bool,
    pub callout_is_left: bool,
    pub callout_x: f64,
    pub callout_y1: f64,
    pub callout_y2: f64,
    pub callout_arm_length: f64,
    pub callout_shape: String,
    pub callout_width: f64,
}

impl Default for Callout {
    fn default() -> Self {
        Self { callout_enabled: false, callout_is_left: true, callout_x: 0., callout_y1: 0., callout_y2: 0., callout_arm_length: 8., callout_shape: "OpenArrow".into(), callout_width: 40. }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Annotation {
    pub id: String,
    pub page_index: usize,
    pub pdf_x: f64,
    pub pdf_y: f64,
    pub width: f64,
    pub height: f64,
    #[serde(flatten)]
    pub callout: Callout,
    pub text: String,
    pub font_size: f64,
    pub font_family: String,
    pub is_bold: bool,
    pub font_color_hex: String,
    pub background_color_hex: String,
    pub border_style: Border,
    pub horizontal_text_alignment: Horizontal,
    pub vertical_text_alignment: Vertical,
}

impl Default for Annotation {
    fn default() -> Self {
        Self { id: uuid::Uuid::new_v4().simple().to_string(), page_index: 0, pdf_x: 0., pdf_y: 0., width: 120., height: 24., callout: Callout { callout_shape: String::new(), ..Callout::default() }, text: "Text".into(), font_size: 12., font_family: "Arial".into(), is_bold: false, font_color_hex: "#000000".into(), background_color_hex: COLORS[0].into(), border_style: Border::Solid, horizontal_text_alignment: Horizontal::Left, vertical_text_alignment: Vertical::Top }
    }
}

impl Annotation {
    pub fn callout_geometry(&self) -> (Coord, Coord, Vec<Coord>) {
        let c = &self.callout;
        let x = c.callout_x;
        let top = c.callout_y1.max(c.callout_y2);
        let bottom = c.callout_y1.min(c.callout_y2);
        let mid = (top + bottom) / 2.;
        let arm = if c.callout_arm_length.is_finite() { c.callout_arm_length.max(1.) } else { 8. };
        let width = if c.callout_width.is_finite() { c.callout_width.max(1.) } else { 40. };
        let [cx, cy] = [self.pdf_x + self.width / 2., self.pdf_y + self.height / 2.];
        let mut anchor = [x, mid];
        let tail = match c.callout_shape.as_str() {
            "LeftBracket" => vec![[x+arm, top], [x, top], [x, bottom], [x+arm, bottom]],
            "RightBracket" => vec![[x-arm, top], [x, top], [x, bottom], [x-arm, bottom]],
            "TopBracket" => { anchor = [x + width/2., top]; vec![[x, top-arm], [x, top], [x+width, top], [x+width, top-arm]] }
            "BottomBracket" => { anchor = [x + width/2., bottom]; vec![[x, bottom+arm], [x, bottom], [x+width, bottom], [x+width, bottom+arm]] }
            "Rectangle" => {
                let (dx, dy) = (cx - (x + width/2.), cy - mid);
                let ratio = (dx.abs() / (width/2.)).max(dy.abs() / ((top-bottom)/2.).max(0.001)).max(1.);
                anchor = [x + width/2. + dx/ratio, mid + dy/ratio];
                vec![[x, top], [x+width, top], [x+width, bottom], [x, bottom], [x, top]]
            }
            _ => {
                let (dx, dy) = (cx - x, cy - mid);
                let len = dx.hypot(dy);
                let (u, v) = if len > 0.001 { (dx/len, dy/len) } else { (1., 0.) };
                vec![[x+u*arm-v*arm/2., mid+v*arm+u*arm/2.], anchor, [x+u*arm+v*arm/2., mid+v*arm-u*arm/2.]]
            }
        };
        let (dx, dy) = (anchor[0] - cx, anchor[1] - cy);
        let ratio = (dx.abs() / (self.width/2.).max(0.001)).max(dy.abs() / (self.height/2.).max(0.001)).max(1.);
        ([cx + dx/ratio, cy + dy/ratio], anchor, tail)
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Row {
    pub form_name: Option<String>,
    pub page_num: i32,
    pub var_name: String,
    pub text: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub annotation_text: String,
    pub annotation_text_domain: String,
    pub annotation_dotted: bool,
    #[serde(flatten)]
    pub callout: Callout,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub line: i32,
    pub form_outline: String,
    pub annotation_unique_id: String,
    pub is_selected: bool,
    pub is_highlighted: bool,
}

impl Default for Row {
    fn default() -> Self {
        Self { form_name: None, page_num: 0, var_name: String::new(), text: String::new(), kind: String::new(), annotation_text: String::new(), annotation_text_domain: String::new(), annotation_dotted: false, callout: Callout::default(), x: 0, y: 0, width: 0, line: 1, form_outline: String::new(), annotation_unique_id: uuid::Uuid::new_v4().to_string(), is_selected: false, is_highlighted: false }
    }
}

impl Row {
    pub fn update_from(&mut self, a: &Annotation) {
        self.annotation_unique_id.clone_from(&a.id);
        self.page_num = a.page_index as i32 + 1;
        self.annotation_text.clone_from(&a.text);
        self.annotation_dotted = a.border_style == Border::Dashed;
        self.callout.clone_from(&a.callout);
        if !SHAPES.contains(&self.callout.callout_shape.as_str()) {
            self.callout.callout_shape = "OpenArrow".into();
        }
        self.x = a.pdf_x.round() as i32;
        self.y = a.pdf_y.round() as i32;
        self.width = a.width.round() as i32;
        self.line = annotation_lines(a.height, a.font_family == "Arial Unicode MS");
    }

    pub fn to_annotation(&self, page_count: usize, chinese: bool) -> Option<Annotation> {
        let page_index = usize::try_from(self.page_num.checked_sub(1)?).ok()?;
        if page_index >= page_count || self.annotation_text.trim().is_empty() { return None; }
        Some(Annotation {
            id: self.annotation_unique_id.clone(), page_index,
            pdf_x: self.x.into(), pdf_y: self.y.into(),
            width: if self.width > 0 { self.width.into() } else { text_width(&self.annotation_text, 12., chinese, false) },
            height: annotation_height(self.line, chinese), text: self.annotation_text.clone(),
            font_family: family(chinese).into(), callout: self.callout.clone(),
            border_style: if self.annotation_dotted { Border::Dashed } else { Border::Solid },
            ..Annotation::default()
        })
    }
}

pub fn family(chinese: bool) -> &'static str { if chinese { "Arial Unicode MS" } else { "Arial" } }
fn line_height(chinese: bool) -> f64 { 14.4 + if chinese { 2.28 } else { 0. } }
pub fn annotation_height(lines: i32, chinese: bool) -> f64 { f64::from(lines.max(1)) * line_height(chinese) + annotation_padding(chinese) }
fn annotation_padding(chinese: bool) -> f64 { if chinese { 1.72 } else { 4. } }
pub fn annotation_lines(height: f64, chinese: bool) -> i32 {
    ((height - annotation_padding(chinese)).max(0.) / line_height(chinese)).round_ties_even().max(1.) as i32
}

pub fn normalize_loaded_font(a: &mut Annotation, chinese: bool) {
    if chinese {
        let lines = annotation_lines(a.height, a.font_family == family(true));
        let legacy = (a.height - 6.) / 16.2;
        if (a.height - annotation_height(lines, false)).abs() <= 0.1 {
            a.height = annotation_height(lines, true);
        } else if legacy >= 1. && (legacy - legacy.round()).abs() * 16.2 <= 0.1 {
            a.height = annotation_height(legacy.round() as i32, true);
        }
        a.is_bold = false;
    }
    a.font_family = family(chinese).into();
}

pub fn text_width(text: &str, font_size: f64, chinese: bool, bold: bool) -> f64 {
    use crate::engine::resources::{FontFace, font_bytes};
    static REGULAR: LazyLock<Option<ttf_parser::Face<'static>>> = LazyLock::new(|| {
        font_bytes(FontFace::Regular).and_then(|b| ttf_parser::Face::parse(b, 0).ok())
    });
    static BOLD: LazyLock<Option<ttf_parser::Face<'static>>> = LazyLock::new(|| {
        font_bytes(FontFace::Bold).and_then(|b| ttf_parser::Face::parse(b, 0).ok())
    });
    static UNICODE: LazyLock<Option<ttf_parser::Face<'static>>> = LazyLock::new(|| {
        font_bytes(FontFace::Unicode).and_then(|b| ttf_parser::Face::parse(b, 0).ok())
    });
    let font = if chinese {
        UNICODE.as_ref()
    } else if bold {
        BOLD.as_ref()
    } else {
        REGULAR.as_ref()
    };
    let advance = |c: char| {
        let units = |face: &ttf_parser::Face<'_>| {
            face.glyph_index(c)
                .and_then(|id| face.glyph_hor_advance(id))
                .map(|w| f64::from(w) / f64::from(face.units_per_em()))
        };
        let fallback = if c.is_ascii() { 0.56 } else { 1.0 };
        font.and_then(units)
            .or_else(|| UNICODE.as_ref().and_then(units))
            .unwrap_or(fallback)
            * font_size
    };
    text.split(['\n', '\r'])
        .map(|line| line.chars().map(advance).sum::<f64>())
        .fold(0., f64::max)
        + 10.
}

pub fn normalize_rows(rows: &mut [Row]) {
    let mut ids = HashSet::new();
    for row in rows {
        while row.annotation_unique_id.trim().is_empty() || row.annotation_unique_id.starts_with("__domain_") || !ids.insert(row.annotation_unique_id.clone()) {
            row.annotation_unique_id = uuid::Uuid::new_v4().to_string();
        }
        row.is_selected = false;
    }
}

fn domain_label(domain: &str, chinese: bool) -> String {
    static LABELS: LazyLock<HashMap<String, String>> = LazyLock::new(|| serde_json::from_str(include_str!("domains.json")).unwrap());
    let label = chinese.then(|| LABELS.get(&format!("zh:{domain}"))).flatten().or_else(|| LABELS.get(&format!("en:{domain}")));
    label.map_or_else(|| domain.to_owned(), |label| format!("{domain} ({label})"))
}

/// Domain label box height in PDF points.
pub const DOMAIN_LABEL_HEIGHT: f64 = 20.;
/// Gap between consecutive domain labels in DIPs at 100% zoom.
pub const DOMAIN_LABEL_GAP: f64 = 4.;
/// Right margin kept free when clamping a domain label width, in DIPs at 100% zoom.
pub const DOMAIN_LABEL_RIGHT_MARGIN: f64 = 8.;

/// `offsets` are `[horizontal, vertical]` base offsets in DIPs at 100% zoom,
/// measured from the page's top-left corner.
pub fn domain_styles(rows: &[Row], pages: &[Page], by_form: bool, chinese: bool, offsets: [i32; 2]) -> (HashMap<String, &'static str>, Vec<Annotation>) {
    let mut page_domains = HashMap::<i32, Vec<String>>::new();
    let mut form_domains = HashMap::<String, Vec<String>>::new();
    let mut page_forms = HashMap::<i32, Vec<String>>::new();
    let form = |row: &Row| row.form_name.as_deref().map(str::trim).filter(|s| by_form && !s.is_empty()).map(str::to_uppercase);
    let push = |list: &mut Vec<String>, value: String| { if !list.contains(&value) { list.push(value); } };
    for row in rows {
        let dom = row.annotation_text_domain.trim().to_uppercase();
        if row.page_num > 0 && !dom.is_empty() {
            push(page_domains.entry(row.page_num).or_default(), dom.clone());
        }
        if let Some(form) = form(row) {
            if row.page_num > 0 { push(page_forms.entry(row.page_num).or_default(), form.clone()); }
            if !dom.is_empty() { push(form_domains.entry(form).or_default(), dom); }
        }
    }
    let color = |i| *COLORS.get(i).unwrap_or(&COLORS[0]);
    let mut colors = HashMap::new();
    for row in rows.iter().filter(|row| row.page_num > 0) {
        let domains = form(row).and_then(|f| form_domains.get(&f)).or_else(|| page_domains.get(&row.page_num));
        let dom = row.annotation_text_domain.trim().to_uppercase();
        let index = domains.and_then(|items| items.iter().position(|d| *d == dom)).unwrap_or(0);
        colors.insert(row.annotation_unique_id.clone(), color(index));
    }
    let mut labels = Vec::new();
    for (page_index, page) in pages.iter().enumerate() {
        let num = page_index as i32 + 1;
        let form_lists = page_forms.get(&num).into_iter().flatten().filter_map(|f| form_domains.get(f));
        let mut seen = HashSet::new();
        let mut x = f64::from(offsets[0]) / BASE_SCALE;
        let top = f64::from(offsets[1]) / BASE_SCALE;
        for (index, (i, domain)) in form_lists.chain(page_domains.get(&num)).flat_map(|items| items.iter().enumerate()).filter(|(_, d)| seen.insert(*d)).enumerate() {
            let text = domain_label(domain, chinese);
            let right = (page.width - x - DOMAIN_LABEL_RIGHT_MARGIN / BASE_SCALE).max(20.);
            let width = text_width(&text, 10., chinese, !chinese).clamp(20., right);
            let [px1, py1] = page.to_pdf([x, top]);
            let [px2, py2] = page.to_pdf([x + width, top + DOMAIN_LABEL_HEIGHT]);
            labels.push(Annotation { id: format!("__domain_{page_index}_{index}"), page_index, pdf_x: px1.min(px2), pdf_y: py1.min(py2), width: (px1-px2).abs(), height: (py1-py2).abs(), text, font_size: 10., font_family: family(chinese).into(), is_bold: !chinese, vertical_text_alignment: Vertical::Center, background_color_hex: color(i).into(), ..Annotation::default() });
            x += width + DOMAIN_LABEL_GAP / BASE_SCALE;
        }
    }
    (colors, labels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotated_page_mapping_roundtrips() {
        let page = Page { width: 400., height: 300., origin: [10., 20.], right: [10., 420.], bottom: [310., 20.] };
        assert_eq!(page.to_pdf([120., 45.]), [55., 140.]);
        assert_eq!(page.to_display([55., 140.]), [120., 45.]);
    }

    #[test]
    fn wire_fields_values_and_callout_geometry() {
        let mut a = Annotation { pdf_x: 60., width: 30., height: 10., border_style: Border::Dashed, ..Annotation::default() };
        a.callout.callout_x = 20.;
        a.callout.callout_y1 = 1.;
        a.callout.callout_y2 = 9.;
        a.callout.callout_shape = "LeftBracket".into();
        let (start, anchor, tail) = a.callout_geometry();
        assert_eq!(start, [60., 5.]);
        assert_eq!(anchor, [20., 5.]);
        assert_eq!(tail, [[28., 9.], [20., 9.], [20., 1.], [28., 1.]]);
        let wire = serde_json::to_value(&a).unwrap();
        assert_eq!(wire["pdfX"], 60.);
        assert_eq!(wire["borderStyle"], "Dashed");
        assert_eq!(wire["calloutY1"], 1.);
        assert_eq!(serde_json::from_value::<Annotation>(wire).unwrap(), a);
    }

    #[test]
    fn normalizes_only_known_legacy_heights() {
        for height in [annotation_height(3, false), 3. * 16.2 + 6.] {
            let mut a = Annotation { height, ..Annotation::default() };
            normalize_loaded_font(&mut a, true);
            assert!((a.height - annotation_height(3, true)).abs() < 0.001);
            let mut row = Row::default();
            row.update_from(&a);
            assert_eq!(row.line, 3);
        }
        let mut a = Annotation { height: 33., ..Annotation::default() };
        normalize_loaded_font(&mut a, true);
        assert_eq!(a.height, 33.);
    }

    #[test]
    fn form_styles_span_pages_without_duplicate_labels() {
        let p = Page { width: 600., height: 800., origin: [0., 800.], right: [600., 800.], bottom: [0., 0.] };
        let row = |num, form: &str, code: &str| Row { page_num: num, form_name: Some(form.into()), annotation_text_domain: code.into(), ..Row::default() };
        let rows = vec![row(1, "form", "AE"), row(2, "FORM", "DM"), row(2, "", "ae")];
        let (colors, labels) = domain_styles(&rows, &[p.clone(), p], true, false, [8, 8]);
        assert_eq!(colors[&rows[1].annotation_unique_id], COLORS[1]);
        assert_eq!(colors[&rows[2].annotation_unique_id], COLORS[1]);
        assert_eq!(labels.len(), 4);
        assert_eq!(labels[2].text, "AE (Adverse Events)");
    }

    #[test]
    fn domain_offsets_position_and_chain_labels() {
        let p = Page { width: 600., height: 800., origin: [0., 800.], right: [600., 800.], bottom: [0., 0.] };
        let rows = [
            Row { page_num: 1, annotation_text_domain: "AE".into(), ..Row::default() },
            Row { page_num: 1, annotation_text_domain: "DM".into(), ..Row::default() },
        ];
        let (_, labels) = domain_styles(&rows, &[p.clone()], false, false, [48, 75]);
        assert_eq!(labels.len(), 2);
        let first = &labels[0];
        // 48 / (96/72) = 36pt from the left; 75 / (96/72) = 56.25pt from the top.
        let [left, top] = p.to_display([first.pdf_x, first.pdf_y + first.height]);
        assert!((left - 36.).abs() < 1e-6);
        assert!((top - 56.25).abs() < 1e-6);
        assert!((first.height - DOMAIN_LABEL_HEIGHT).abs() < 1e-6);
        let [gap, _] = p.to_display([labels[1].pdf_x, labels[1].pdf_y]);
        assert!((gap - (36. + first.width + DOMAIN_LABEL_GAP / BASE_SCALE)).abs() < 1e-6);
        // Labels stay on the same row regardless of the horizontal offset.
        assert!((labels[1].pdf_y - first.pdf_y).abs() < 1e-6);

        let (_, defaults) = domain_styles(&rows, &[p], false, false, [8, 8]);
        assert_eq!(defaults[0].pdf_x, 6.);
        assert_eq!(defaults[0].pdf_y, 800. - 6. - DOMAIN_LABEL_HEIGHT);
    }
}
