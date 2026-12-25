//! Column definitions, typed cell accessors, and row validation rules.

use crate::model::{Row, SHAPES};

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

    #[cfg(test)]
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
                    ColKey::Form => row.form_name = (!text.is_empty()).then_some(text),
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
