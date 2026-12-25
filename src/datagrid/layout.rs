//! Column geometry for the annotation grid.
//!
//! Mirrors `DataGridLayout` from the Avalonia control: a snapshot of column
//! widths, content positions and the three horizontal regions
//! (left-pinned / scrollable / right-pinned). Drawing, hit-testing and editor
//! placement all read from this snapshot.

use super::{Column, WidthSpec};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Region {
    LeftPinned,
    Scrollable,
    RightPinned,
}

#[derive(Clone, Debug, Default)]
pub struct GridLayout {
    pub widths: Vec<f64>,
    pub lefts: Vec<f64>,
    pub regions: Vec<Region>,
    pub left_count: usize,
    pub right_start: usize,
    pub left_width: f64,
    pub right_width: f64,
    pub scroll_width: f64,
    pub viewport_width: f64,
}

impl GridLayout {
    pub fn compute(columns: &[Column], viewport_width: f64) -> Self {
        let count = columns.len();
        let viewport = if viewport_width.is_finite() && viewport_width > 0. {
            viewport_width
        } else {
            0.
        };
        if count == 0 {
            return Self {
                viewport_width: viewport,
                ..Self::default()
            };
        }

        let widths = resolve_widths(columns, viewport);
        let left_count = columns.iter().take_while(|c| c.frozen).count().min(count);
        let right_count = columns
            .iter()
            .rev()
            .take_while(|c| c.frozen)
            .count()
            .min(count - left_count);
        let right_start = count - right_count;

        let mut lefts = vec![0.; count];
        let mut regions = vec![Region::Scrollable; count];
        let mut x = 0.;
        let (mut left_width, mut right_width, mut scroll_width) = (0., 0., 0.);
        for i in 0..count {
            lefts[i] = x;
            let w = widths[i];
            let region = if i < left_count {
                left_width += w;
                Region::LeftPinned
            } else if i >= right_start {
                right_width += w;
                Region::RightPinned
            } else {
                scroll_width += w;
                Region::Scrollable
            };
            regions[i] = region;
            x += w;
        }

        Self {
            widths,
            lefts,
            regions,
            left_count,
            right_start,
            left_width,
            right_width,
            scroll_width,
            viewport_width: viewport,
        }
    }

    /// Width of the scrollable band between the pinned regions.
    pub fn scroll_viewport(&self) -> f64 {
        (self.viewport_width - self.left_width - self.right_width).max(0.)
    }

    pub fn max_scroll_x(&self) -> f64 {
        (self.scroll_width - self.scroll_viewport()).max(0.)
    }

    /// Viewport x / width of a column. Hidden columns return zero width.
    pub fn column_rect(&self, col: usize, h_offset: f64) -> (f64, f64) {
        let Some(&width) = self.widths.get(col) else {
            return (0., 0.);
        };
        if width <= 0. {
            return (0., 0.);
        }
        let x = match self.regions[col] {
            Region::LeftPinned => self.lefts[col],
            Region::RightPinned => {
                self.viewport_width - self.right_width + (self.lefts[col] - self.left_width - self.scroll_width)
            }
            Region::Scrollable => self.lefts[col] - h_offset,
        };
        (x, width)
    }

    /// Columns intersecting the viewport, in column order.
    pub fn visible_columns(&self, h_offset: f64) -> Vec<usize> {
        let mut out = Vec::with_capacity(self.widths.len());
        for col in 0..self.widths.len() {
            if self.widths[col] <= 0. {
                continue;
            }
            let (x, w) = self.column_rect(col, h_offset);
            let in_scroll_band = match self.regions[col] {
                Region::LeftPinned => true,
                Region::RightPinned => true,
                Region::Scrollable => x + w > self.left_width && x < self.viewport_width - self.right_width,
            };
            if in_scroll_band && x + w > 0. && x < self.viewport_width {
                out.push(col);
            }
        }
        out
    }

    /// Column at viewport x. Pinned columns win over scrolling content.
    pub fn column_at(&self, x: f64, h_offset: f64, clamp: bool) -> Option<usize> {
        if self.widths.is_empty() || !x.is_finite() {
            return None;
        }
        if !clamp && (x < 0. || x >= self.viewport_width) {
            return None;
        }
        let target_x = if clamp {
            x.clamp(0., (self.viewport_width - 1e-6).max(0.))
        } else {
            x
        };
        let band_left = self.left_width;
        let band_right = (self.viewport_width - self.right_width).max(band_left);
        // Right pinned first.
        for col in self.right_start..self.widths.len() {
            let (left, width) = self.column_rect(col, h_offset);
            if width > 0. && target_x >= left && target_x < left + width {
                return Some(col);
            }
        }
        // Left pinned.
        for col in 0..self.left_count {
            let (left, width) = self.column_rect(col, h_offset);
            if width > 0. && target_x >= left && target_x < left + width {
                return Some(col);
            }
        }
        // Scrollable region (clipped to visible scroll band).
        if target_x >= band_left && target_x < band_right {
            for col in self.left_count..self.right_start {
                let (left, width) = self.column_rect(col, h_offset);
                if width > 0. && target_x >= left && target_x < left + width {
                    return Some(col);
                }
            }
        }
        if !clamp {
            return None;
        }
        // Clamp to the nearest visible column intersecting the viewport band.
        let mut best: Option<(f64, usize)> = None;
        for col in 0..self.widths.len() {
            let (left, width) = self.column_rect(col, h_offset);
            if width <= 0. {
                continue;
            }
            let (vis_l, vis_r) = match self.regions.get(col) {
                Some(Region::Scrollable) => (left.max(band_left), (left + width).min(band_right)),
                _ => (left.max(0.), (left + width).min(self.viewport_width)),
            };
            if vis_r <= vis_l {
                continue;
            }
            let dist = if target_x < vis_l {
                vis_l - target_x
            } else if target_x > vis_r {
                target_x - vis_r
            } else {
                0.
            };
            if best.is_none_or(|(d, _)| dist < d) {
                best = Some((dist, col));
            }
        }
        best.map(|(_, col)| col)
    }
}

/// Resolve fixed and star column widths, honoring minimum widths. Hidden
/// columns collapse to zero.
fn resolve_widths(columns: &[Column], viewport: f64) -> Vec<f64> {
    let mut widths = vec![0.; columns.len()];
    let mut fixed = 0.;
    let mut stars: Vec<usize> = Vec::new();
    for (i, col) in columns.iter().enumerate() {
        if !col.visible {
            continue;
        }
        match col.width {
            WidthSpec::Pixels(w) => {
                let w = if w.is_finite() { w.max(col.min_width) } else { col.min_width };
                widths[i] = w;
                fixed += w;
            }
            WidthSpec::Star(w) if w.is_finite() && w > 0. => stars.push(i),
            WidthSpec::Star(_) => {
                widths[i] = col.min_width;
                fixed += col.min_width;
            }
        }
    }
    if stars.is_empty() {
        return widths;
    }
    let mut remaining = (viewport - fixed).max(0.);
    let mut unresolved = stars;
    while !unresolved.is_empty() {
        let total: f64 = unresolved
            .iter()
            .map(|&i| match columns[i].width {
                WidthSpec::Star(w) if w.is_finite() && w > 0. => w,
                _ => 0.,
            })
            .sum();
        let pass_remaining = remaining;
        let mut constrained = false;
        let mut clamped_sum = 0.;
        let mut next_unresolved = Vec::with_capacity(unresolved.len());
        for &col in &unresolved {
            let weight = match columns[col].width {
                WidthSpec::Star(w) if w.is_finite() && w > 0. => w,
                _ => 0.,
            };
            let target = if total > 0. { pass_remaining * weight / total } else { 0. };
            let clamped = target.max(columns[col].min_width);
            if (clamped - target).abs() >= 0.01 {
                widths[col] = clamped;
                clamped_sum += clamped;
                constrained = true;
            } else {
                next_unresolved.push(col);
            }
        }
        if constrained {
            remaining = (remaining - clamped_sum).max(0.);
            unresolved = next_unresolved;
            continue;
        }
        for &col in &unresolved {
            let weight = match columns[col].width {
                WidthSpec::Star(w) if w.is_finite() && w > 0. => w,
                _ => 0.,
            };
            widths[col] = if total > 0. { pass_remaining * weight / total } else { 0. };
        }
        break;
    }
    widths
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::datagrid::{default_columns, ColKey};

    #[test]
    fn star_columns_fill_viewport_and_respect_minimums() {
        let columns = default_columns();
        let layout = GridLayout::compute(&columns, 1600.);
        let form = ColKey::Form.index();
        let var = ColKey::Var.index();
        let text = ColKey::Text.index();
        let annotation = ColKey::Annotation.index();
        // Fixed columns total 930; the remaining 670 is shared 1:1:2:2. Form and
        // Var clamp to their minimums (150/120), leaving 400 split 1:1 between
        // Text and Annotation.
        assert!((layout.widths[form] - 150.).abs() < 0.01);
        assert!((layout.widths[var] - 120.).abs() < 0.01);
        assert!((layout.widths[text] - 200.).abs() < 0.01);
        assert!((layout.widths[annotation] - 200.).abs() < 0.01);
        assert!((layout.widths.iter().sum::<f64>() - 1600.).abs() < 0.01);
        assert!(layout.left_width > 0.);
        assert_eq!(layout.regions[form], Region::LeftPinned);
        assert_eq!(layout.regions[var], Region::Scrollable);

        // Narrow viewport: star columns collapse to their minimums and scroll horizontally.
        let narrow = GridLayout::compute(&columns, 900.);
        assert!((narrow.widths[form] - 150.).abs() < 0.01);
        assert!((narrow.widths[var] - 120.).abs() < 0.01);
        assert!((narrow.widths[text] - 180.).abs() < 0.01);
        assert!((narrow.widths[annotation] - 180.).abs() < 0.01);
        assert!(narrow.max_scroll_x() > 0.);
    }

    #[test]
    fn frozen_column_stays_pinned_and_hit_testing_matches_rects() {
        let columns = default_columns();
        let layout = GridLayout::compute(&columns, 1200.);
        let frozen_w = layout.widths[ColKey::Form.index()];
        let (x, w) = layout.column_rect(ColKey::Form.index(), 500.);
        assert_eq!(x, 0.);
        assert_eq!(w, frozen_w);

        // After scrolling, the scrollable column right of the frozen column starts at frozen_w.
        let next = ColKey::Page.index();
        let (nx, nw) = layout.column_rect(next, 500.);
        assert!((nx - (layout.lefts[next] - 500.)).abs() < 1e-9);
        assert_eq!(layout.column_at(frozen_w - 1., 500., false), Some(ColKey::Form.index()));
        assert_eq!(layout.column_at(frozen_w + 1., 0., false), Some(next));
        assert!((nw - 80.).abs() < 0.01);
    }

    #[test]
    fn hidden_columns_collapse_and_skip_hit_testing() {
        let mut columns = default_columns();
        columns[ColKey::Page.index()].visible = false;
        let layout = GridLayout::compute(&columns, 1400.);
        assert_eq!(layout.widths[ColKey::Page.index()], 0.);
        assert_eq!(layout.column_rect(ColKey::Page.index(), 0.), (0., 0.));
        assert!(!layout.visible_columns(0.).contains(&ColKey::Page.index()));
        // Kind column shifts left to occupy the hidden column's place.
        let kind_x = layout.column_rect(ColKey::Kind.index(), 0.).0;
        let form_w = layout.widths[ColKey::Form.index()];
        assert!((kind_x - form_w).abs() < 0.01);
    }

    #[test]
    fn resolve_widths_uses_pass_total_without_wasting_space() {
        let mut cols = default_columns();
        for c in &mut cols {
            c.visible = false;
        }
        cols[ColKey::Text.index()].visible = true;
        cols[ColKey::Text.index()].width = WidthSpec::Star(1.0);
        cols[ColKey::Text.index()].min_width = 100.0;
        cols[ColKey::Annotation.index()].visible = true;
        cols[ColKey::Annotation.index()].width = WidthSpec::Star(1.0);
        cols[ColKey::Annotation.index()].min_width = 250.0;

        let widths = resolve_widths(&cols, 400.0);
        assert!((widths[ColKey::Annotation.index()] - 250.0).abs() < 0.01);
        assert!((widths[ColKey::Text.index()] - 150.0).abs() < 0.01);
    }

    #[test]
    fn column_at_respects_viewport_and_scroll_band() {
        let columns = default_columns();
        let layout = GridLayout::compute(&columns, 800.0);
        assert_eq!(layout.column_at(-10.0, 200.0, false), None);
        assert_eq!(layout.column_at(850.0, 200.0, false), None);
        assert_eq!(layout.column_at(-10.0, 200.0, true), Some(ColKey::Form.index()));
    }
}
