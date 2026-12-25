//! Virtualized PDF page viewer, annotation overlay, drag/zoom/scroll logic,
//! and Domain offset scrub controls.

use std::sync::Arc;

use gpui_icons::LucideIcon;
use gpui_kit::{prelude::*, *};
use gpuicn::{
    button::{Button, ButtonSize, ButtonVariant},
    empty::{Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyMediaVariant, EmptyTitle},
    input::{Input, InputState},
    scroll_area::scroll_area_scrollbar_for,
    separator::Separator,
    theme::UiTheme,
    toggle::{Toggle, ToggleSize, ToggleVariant},
};

use crate::{
    model::{self, Annotation, BASE_SCALE, Border, Coord, Horizontal, Page, Vertical},
    settings,
};

use super::{
    FileAction, Workspace,
    dialogs::{btn_fg, button_content, color, icon_svg, muted},
    worker::work,
};

pub(super) const GUTTER: f32 = 20.;
pub(super) const PAGE_GAP: f32 = 16.;

#[derive(Clone, Copy, Debug)]
pub(super) struct PageSlot {
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(super) struct RenderKey {
    pub document: u64,
    pub page: usize,
    pub scale: u32,
}

pub(super) struct Drag {
    pub id: String,
    pub start: Coord,
    pub original: Annotation,
    pub candidate: Annotation,
    pub kind: DragKind,
}

#[derive(Clone, Copy)]
pub(super) enum DragKind {
    Box,
    Callout,
}

#[derive(Clone, Copy)]
pub(super) struct ScrubDrag {
    pub axis: usize,
    pub press_x: f32,
    pub last_x: f32,
    pub start: i32,
    pub raw: f64,
    pub active: bool,
    pub value: i32,
}

pub(super) fn page_layout(pages: &[Page], zoom: f64) -> (Vec<PageSlot>, f32, f32) {
    let scale = BASE_SCALE * zoom;
    let mut slots = Vec::with_capacity(pages.len());
    let mut y = GUTTER;
    let mut max_w = 0.0_f32;
    for p in pages {
        let width = (p.width * scale) as f32;
        let height = (p.height * scale) as f32;
        slots.push(PageSlot { top: y, width, height });
        max_w = max_w.max(width);
        y += height + PAGE_GAP;
    }
    let content_width = if slots.is_empty() { 0. } else { max_w + 2. * GUTTER };
    let content_height = if slots.is_empty() { 0. } else { y - PAGE_GAP + GUTTER };
    (slots, content_width, content_height)
}

pub(super) fn visible_page_range(
    slots: &[PageSlot],
    view_top: f32,
    view_bottom: f32,
    margin: f32,
    fallback: usize,
) -> std::ops::Range<usize> {
    if slots.is_empty() {
        return 0..0;
    }
    if view_bottom <= view_top + 1.0 {
        let start = fallback.min(slots.len() - 1);
        return start..(start + 2).min(slots.len());
    }
    let min_y = view_top - margin;
    let max_y = view_bottom + margin;
    let first = slots.partition_point(|slot| slot.top + slot.height < min_y);
    if first >= slots.len() {
        return (slots.len() - 1)..slots.len();
    }
    let end = slots[first..].partition_point(|slot| slot.top <= max_y) + first;
    if end > first {
        first..end
    } else if view_bottom < slots[0].top {
        0..1
    } else {
        (slots.len() - 1)..slots.len()
    }
}

pub(super) fn dominant_page(slots: &[PageSlot], view_top: f32, view_bottom: f32, fallback: usize) -> usize {
    if slots.is_empty() {
        return 0;
    }
    if view_bottom <= view_top + 1.0 {
        return fallback.min(slots.len() - 1);
    }
    let first = slots.partition_point(|slot| slot.top + slot.height < view_top);
    let end = if first < slots.len() {
        slots[first..].partition_point(|slot| slot.top <= view_bottom) + first
    } else {
        slots.len()
    };
    let mut best: Option<(usize, f32)> = None;
    for i in first..end {
        let slot = slots[i];
        let overlap = (slot.top + slot.height).min(view_bottom) - slot.top.max(view_top);
        if overlap > 0.0 && best.is_none_or(|(_, b)| overlap > b) {
            best = Some((i, overlap));
        }
    }
    if let Some((idx, _)) = best {
        return idx;
    }
    let center = (view_top + view_bottom) * 0.5;
    let lo = first.saturating_sub(1);
    let hi = (end + 1).min(slots.len());
    (lo..hi)
        .min_by(|&ia, &ib| {
            let da = ((slots[ia].top + slots[ia].height * 0.5) - center).abs();
            let db = ((slots[ib].top + slots[ib].height * 0.5) - center).abs();
            da.total_cmp(&db)
        })
        .unwrap_or(0)
}

pub(super) fn anchored_scroll_offset(
    pages: &[Page],
    old_zoom: f64,
    new_zoom: f64,
    viewport_size: Size<Pixels>,
    old_offset: Point<Pixels>,
    anchor_local: Point<Pixels>,
) -> Point<Pixels> {
    let (old_slots, old_cw, _) = page_layout(pages, old_zoom);
    let (new_slots, new_cw, new_ch) = page_layout(pages, new_zoom);
    if old_slots.is_empty() {
        return old_offset;
    }
    let vw = f32::from(viewport_size.width).max(0.);
    let vh = f32::from(viewport_size.height).max(0.);
    let ax = f32::from(anchor_local.x);
    let ay = f32::from(anchor_local.y);
    let old_cx = -f32::from(old_offset.x) + ax;
    let old_cy = -f32::from(old_offset.y) + ay;

    let last = old_slots.len() - 1;
    let (idx, new_cy) = if old_cy < old_slots[0].top {
        (0, old_cy)
    } else if old_cy > old_slots[last].top + old_slots[last].height {
        let old_bottom = old_slots[last].top + old_slots[last].height;
        let new_bottom = new_slots[last].top + new_slots[last].height;
        (last, new_bottom + (old_cy - old_bottom))
    } else {
        let mut found = (last, old_cy);
        for i in 0..old_slots.len() {
            let slot = old_slots[i];
            if old_cy <= slot.top + slot.height {
                if old_cy >= slot.top {
                    let frac = (old_cy - slot.top) / slot.height.max(1.0);
                    found = (i, new_slots[i].top + frac * new_slots[i].height);
                } else {
                    let prev = i.saturating_sub(1);
                    let gap_off = old_cy - (old_slots[prev].top + old_slots[prev].height);
                    found = (prev, new_slots[prev].top + new_slots[prev].height + gap_off);
                }
                break;
            }
        }
        found
    };

    let old_stack_w = vw.max(old_cw);
    let new_stack_w = vw.max(new_cw);
    let old_left = (old_stack_w - old_slots[idx].width) * 0.5;
    let new_left = (new_stack_w - new_slots[idx].width) * 0.5;
    let frac_x = (old_cx - old_left) / old_slots[idx].width.max(1.0);
    let new_cx = new_left + frac_x * new_slots[idx].width;

    let ox = -(new_cx - ax).clamp(0.0, (new_stack_w - vw).max(0.0));
    let oy = -(new_cy - ay).clamp(0.0, (new_ch - vh).max(0.0));
    point(px(ox), px(oy))
}

fn segment_distance([px, py]: Coord, [ax, ay]: Coord, [bx, by]: Coord) -> f64 {
    let (dx, dy) = (bx - ax, by - ay);
    let t = (((px - ax) * dx + (py - ay) * dy) / (dx * dx + dy * dy).max(1e-12)).clamp(0., 1.);
    (px - ax - t * dx).hypot(py - ay - t * dy)
}

fn domain_scrub_field(
    axis: usize,
    label: &'static str,
    aria: &'static str,
    input: &Entity<InputState>,
    theme: &UiTheme,
    ready: bool,
    cx: &mut Context<Workspace>,
) -> Div {
    div()
        .flex()
        .items_center()
        .h(px(24.))
        .flex_none()
        .rounded(px(6.))
        .border_1()
        .border_color(theme.colors.input)
        .bg(theme.colors.background)
        .overflow_hidden()
        .child(
            div()
                .id(("domain-scrub", axis))
                .flex()
                .items_center()
                .justify_center()
                .h_full()
                .w(px(20.))
                .bg(theme.colors.muted)
                .text_size(px(11.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.colors.muted_foreground)
                .cursor(CursorStyle::ResizeLeftRight)
                .when(ready, |d| d.hover(|style| style.bg(theme.colors.accent.opacity(0.18))))
                .aria_label(aria)
                .on_mouse_down(MouseButton::Left, cx.listener(move |s, e, w, cx| s.scrub_down(axis, e, w, cx)))
                .child(label),
        )
        .child(
            Input::new(input)
                .bordered(false)
                .aria_label(aria)
                .disabled(!ready)
                .h(px(22.))
                .w(px(46.))
                .px(px(4.))
                .text_size(px(12.)),
        )
        .child(div().pr(px(5.)).text_size(px(10.)).text_color(theme.colors.muted_foreground).child("px"))
}

pub(super) fn domain_position_control(
    offsets: &[Entity<InputState>; 2],
    theme: &UiTheme,
    ready: bool,
    cx: &mut Context<Workspace>,
) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .child(icon_svg(LucideIcon::Move, 13., theme.colors.muted_foreground))
        .child(div().text_size(px(12.)).text_color(theme.colors.muted_foreground).child("Domain 位置"))
        .child(domain_scrub_field(0, "X", "Domain 水平偏移", &offsets[0], theme, ready, cx))
        .child(domain_scrub_field(1, "Y", "Domain 垂直偏移", &offsets[1], theme, ready, cx))
}

fn annotation_element(a: &Annotation, bg_override: Option<&'static str>, page: &Page, scale: f64, selected: bool) -> Div {
    let ([x, y], [width, height]) = page.display_box(a);
    let dip = |p: f64| px((p * scale) as f32);
    let border_w = dip(1.).max(px(1.));
    let font_size = a.font_size.clamp(1., 144.);
    let box_w = dip(width);
    let box_h = dip(height);
    let fg = color(&a.font_color_hex, 0x222222);
    let bg_hex = bg_override.unwrap_or(a.background_color_hex.as_str());
    let box_el = div()
        .overflow_hidden()
        .border(border_w)
        .border_color(fg)
        .when(a.border_style == Border::Dashed, |d| d.border_dashed())
        .bg(color(bg_hex, 0xbfffff))
        .flex()
        .flex_col()
        .px(dip(1.5))
        .py(dip(0.5))
        .text_color(fg)
        .font_family(a.font_family.clone())
        .text_size(dip(font_size))
        .line_height(dip(font_size * if a.font_family == model::family(true) { 1.39 } else { 1.2 }))
        .when(a.is_bold, |d| d.font_weight(FontWeight::BOLD))
        .map(|d| match a.vertical_text_alignment {
            Vertical::Top => d.justify_start(),
            Vertical::Center => d.justify_center(),
            Vertical::Bottom => d.justify_end(),
        })
        .text_align(match a.horizontal_text_alignment {
            Horizontal::Left => TextAlign::Left,
            Horizontal::Center => TextAlign::Center,
            Horizontal::Right => TextAlign::Right,
        })
        .child(a.text.clone());

    if !selected {
        return box_el.absolute().left(dip(x)).top(dip(y)).w(box_w).h(box_h);
    }

    let pad = dip(10.).max(px(8.)).min(px(18.));
    let outer_w = box_w + pad * 2.;
    let outer_h = box_h + pad * 2.;
    let frame_blue = rgb(0x4a82c4);
    let blush_bg = rgb(0xfdeaea).opacity(0.86);
    let handle_sz = px(11.);
    let half = px(5.5);
    let handle = |hx: Pixels, hy: Pixels| {
        div()
            .absolute()
            .left(hx)
            .top(hy)
            .w(handle_sz)
            .h(handle_sz)
            .rounded_full()
            .bg(frame_blue)
            .border_2()
            .border_color(rgb(0xffffff))
            .shadow(vec![BoxShadow {
                color: rgba(0x0000_0028).into(),
                offset: point(px(0.), px(1.)),
                blur_radius: px(3.),
                spread_radius: px(0.),
                inset: false,
            }])
    };
    let mid_x = (outer_w - handle_sz) / 2.;
    let mid_y = (outer_h - handle_sz) / 2.;

    div()
        .absolute()
        .left(dip(x) - pad)
        .top(dip(y) - pad)
        .w(outer_w)
        .h(outer_h)
        .child(
            div()
                .absolute()
                .inset_0()
                .bg(blush_bg)
                .border(px(1.5))
                .border_color(frame_blue)
                .shadow(vec![BoxShadow {
                    color: rgba(0x0000_0026).into(),
                    offset: point(px(0.), px(2.)),
                    blur_radius: px(8.),
                    spread_radius: px(0.),
                    inset: false,
                }]),
        )
        .child(box_el.absolute().left(pad).top(pad).w(box_w).h(box_h))
        .child(handle(-half, -half))
        .child(handle(mid_x, -half))
        .child(handle(outer_w - half, -half))
        .child(handle(-half, mid_y))
        .child(handle(outer_w - half, mid_y))
        .child(handle(-half, outer_h - half))
        .child(handle(mid_x, outer_h - half))
        .child(handle(outer_w - half, outer_h - half))
}

impl Workspace {
    pub(super) fn page_layout_cached<R>(&self, f: impl FnOnce(&[PageSlot], f32, f32) -> R) -> R {
        let doc = self.document;
        let zoom_bits = self.zoom.to_bits();
        {
            let mut cache = self.cached_page_layout.borrow_mut();
            if cache.0 != doc || cache.1 != zoom_bits || cache.2.len() != self.pages.len() {
                let (slots, cw, ch) = page_layout(&self.pages, self.zoom);
                *cache = (doc, zoom_bits, slots, cw, ch);
            }
        }
        let cache = self.cached_page_layout.borrow();
        f(&cache.2, cache.3, cache.4)
    }

    pub(super) fn locate(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        let row = &self.content.rows[index];
        let page_index = row.page_num.saturating_sub(1) as usize;
        if row.page_num < 1 || page_index >= self.pages.len() { return; }
        let page = &self.pages[page_index];
        let at = if let Some(a) = self.content.annotations.get(&row.annotation_unique_id) {
            let ([x, y], [width, height]) = page.display_box(a);
            [x + width / 2., y + height / 2.]
        } else {
            page.to_display([row.x.into(), row.y.into()])
        };
        self.page = page_index;
        self.page_input.update(cx, |s, cx| s.set_value((page_index + 1).to_string(), w, cx));
        self.center_on(page_index, at);
        self.ensure_render(w, cx);
        cx.notify();
    }

    fn center_on(&mut self, page_index: usize, [x, y]: Coord) {
        let (slots, content_w, content_h) = page_layout(&self.pages, self.zoom);
        let Some(slot) = slots.get(page_index) else { return; };
        let viewport = self.page_scroll.bounds().size;
        let vw = f32::from(viewport.width).max(0.);
        let vh = f32::from(viewport.height).max(0.);
        let stack_w = vw.max(content_w);
        let page_left = (stack_w - slot.width) * 0.5;
        let scale = BASE_SCALE * self.zoom;
        let target_x = page_left + (x * scale) as f32;
        let target_y = slot.top + (y * scale) as f32;
        let ox = -(target_x - vw * 0.5).clamp(0.0, (stack_w - vw).max(0.0));
        let oy = -(target_y - vh * 0.5).clamp(0.0, (content_h - vh).max(0.0));
        self.page_scroll.set_offset(point(px(ox), px(oy)));
        self.last_scroll_y = px(oy);
    }

    pub(super) fn set_page(&mut self, page: usize, w: &mut Window, cx: &mut Context<Self>) {
        if page >= self.pages.len() { return; }
        self.page = page;
        self.drag = None;
        let (slots, _, content_h) = page_layout(&self.pages, self.zoom);
        let vh = f32::from(self.page_scroll.bounds().size.height).max(0.);
        let max_y = (content_h - vh).max(0.0);
        let target_y = px(-((slots[page].top - GUTTER).clamp(0.0, max_y)));
        self.page_scroll.set_offset(point(px(0.), target_y));
        self.last_scroll_y = target_y;
        self.page_input.update(cx, |s, cx| s.set_value((page + 1).to_string(), w, cx));
        self.ensure_render(w, cx);
        cx.notify();
    }

    fn set_zoom(&mut self, zoom: f64, anchor: Option<Point<Pixels>>, debounce: bool, w: &mut Window, cx: &mut Context<Self>) {
        let old_zoom = self.zoom;
        let new_zoom = zoom.clamp(0.25, 4.);
        if (new_zoom - old_zoom).abs() < 1e-4 { return; }
        let vb = self.page_scroll.bounds();
        let anchor_local = anchor
            .map(|p| point(p.x - vb.origin.x, p.y - vb.origin.y))
            .unwrap_or_else(|| point(vb.size.width * 0.5, vb.size.height * 0.5));
        let next_offset = anchored_scroll_offset(&self.pages, old_zoom, new_zoom, vb.size, self.page_scroll.offset(), anchor_local);
        self.zoom = new_zoom;
        self.drag = None;
        self.page_scroll.set_offset(next_offset);
        self.last_scroll_y = next_offset.y;
        self.zoom_render_seq = self.zoom_render_seq.wrapping_add(1);
        if debounce {
            let seq = self.zoom_render_seq;
            self.zoom_debouncing = true;
            cx.spawn(async move |view, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(100))
                    .await;
                let _ = view.update(cx, move |this, cx| {
                    if this.zoom_render_seq == seq {
                        this.zoom_debouncing = false;
                        cx.notify();
                    }
                });
            })
            .detach();
        } else {
            self.zoom_debouncing = false;
            self.ensure_render(w, cx);
        }
        cx.notify();
    }

    /// Update zoom and scroll offset together before triggering a single render pass.
    fn fit_page(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.pages.is_empty() || self.page >= self.pages.len() { return; }
        let size = self.page_scroll.bounds().size;
        let p = &self.pages[self.page];
        let fit = (f64::from(f32::from(size.width) - 2. * GUTTER) / p.width)
            .min(f64::from(f32::from(size.height) - 2. * GUTTER) / p.height)
            / BASE_SCALE;
        let clamped = fit.clamp(0.25, 4.);
        self.zoom = clamped;
        self.drag = None;
        self.zoom_render_seq = self.zoom_render_seq.wrapping_add(1);
        self.zoom_debouncing = false;
        let vh = f32::from(size.height).max(0.);
        let target_y = self.page_layout_cached(|slots, _, content_h| {
            let max_y = (content_h - vh).max(0.0);
            px(-((slots[self.page].top - GUTTER).clamp(0.0, max_y)))
        });
        self.page_scroll.set_offset(point(px(0.), target_y));
        self.last_scroll_y = target_y;
        let page_label = (self.page + 1).to_string();
        self.page_input.update(cx, |s, cx| s.set_value(page_label, w, cx));
        self.ensure_render(w, cx);
        cx.notify();
    }

    pub(super) fn sync_page_from_scroll(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.pages.is_empty() { return; }
        let offset_y = self.page_scroll.offset().y;
        if (f32::from(offset_y) - f32::from(self.last_scroll_y)).abs() <= 0.5 { return; }
        self.last_scroll_y = offset_y;
        let view_top = (-f32::from(offset_y)).max(0.);
        let view_h = f32::from(self.page_scroll.bounds().size.height).max(0.);
        let active = self.page_layout_cached(|slots, _, _| dominant_page(slots, view_top, view_top + view_h, self.page));
        if active != self.page {
            self.page = active;
            if !self.page_input.read(cx).focus_handle(cx).is_focused(w) {
                let page_input = self.page_input.clone();
                let label = (active + 1).to_string();
                w.defer(cx, move |w, cx| {
                    page_input.update(cx, |s, cx| s.set_value(label, w, cx));
                });
            }
        }
    }

    fn on_pdf_scroll(&mut self, e: &ScrollEvent, w: &mut Window, cx: &mut Context<Self>) {
        if self.pages.is_empty() || self.busy { return; }
        if e.modifiers.control || e.modifiers.platform {
            let steps = match e.delta {
                ScrollDelta::Lines(p) => f64::from(p.y) / 3.0,
                ScrollDelta::Pixels(p) => f64::from(f32::from(p.y)) / 100.0,
            };
            if steps.abs() > 1e-4 {
                self.set_zoom(self.zoom * 1.15_f64.powf(steps.clamp(-3.0, 3.0)), Some(e.position), true, w, cx);
            }
            cx.stop_propagation();
            return;
        }
        if e.modifiers.shift {
            let delta = e.delta.pixel_delta(w.line_height());
            if delta.x.is_zero() && !delta.y.is_zero() {
                let mut off = self.page_scroll.offset();
                let max_x = self.page_scroll.max_offset().x.max(px(0.));
                off.x = (off.x + delta.y).clamp(-max_x, px(0.));
                self.page_scroll.set_offset(off);
                cx.stop_propagation();
                cx.notify();
            }
        }
    }

    fn on_pdf_pinch(&mut self, e: &PinchEvent, w: &mut Window, cx: &mut Context<Self>) {
        if self.pages.is_empty() || self.busy { return; }
        let factor = (1.0 + f64::from(e.delta)).clamp(0.5, 2.0);
        self.set_zoom(self.zoom * factor, Some(e.position), true, w, cx);
        cx.stop_propagation();
    }

    fn render_key_for(&self, page: usize, w: &Window) -> Option<RenderKey> {
        let p = self.pages.get(page)?;
        let max_edge = f64::from(crate::engine::pdfium::MAX_RENDER_LONG_EDGE);
        let scale = (BASE_SCALE * self.zoom * f64::from(w.scale_factor())).min(max_edge / p.width.max(p.height));
        Some(RenderKey { document: self.document, page, scale: (scale * 10_000.).round().max(1.) as u32 })
    }

    fn visible_and_prefetch_pages(&self) -> (std::ops::Range<usize>, std::ops::Range<usize>) {
        let view_top = (-f32::from(self.page_scroll.offset().y)).max(0.);
        let view_h = f32::from(self.page_scroll.bounds().size.height).max(0.);
        let visible = self.page_layout_cached(|slots, _, _| visible_page_range(slots, view_top, view_top + view_h, 0.0, self.page));
        let prefetch = visible.start.saturating_sub(1)..(visible.end + 1).min(self.pages.len());
        (visible, prefetch)
    }

    pub(super) fn ensure_render(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        const MAX_CACHE_BYTES: usize = 96 * 1024 * 1024;
        if self.loading.is_some() || self.busy || self.pages.is_empty() { return; }
        let (visible, prefetch) = self.visible_and_prefetch_pages();
        let mut candidates: Vec<usize> = visible.clone().collect();
        candidates.sort_by_key(|p| p.abs_diff(self.page));
        let cached_bytes_in_prefetch: usize = self
            .cache
            .iter()
            .filter(|(k, _, _)| k.document == self.document && prefetch.contains(&k.page))
            .map(|(_, _, n)| *n)
            .sum();
        if cached_bytes_in_prefetch < MAX_CACHE_BYTES {
            for p in prefetch.clone() {
                if !visible.contains(&p) {
                    candidates.push(p);
                }
            }
        }
        let Some(key) = candidates.into_iter().find_map(|p| {
            let key = self.render_key_for(p, w)?;
            if self.render_errors.contains_key(&key) {
                return None;
            }
            if self.zoom_debouncing
                && self.cache.iter().any(|(k, _, _)| k.document == self.document && k.page == p)
            {
                return None;
            }
            if let Some(pos) = self.cache.iter().position(|(k, _, _)| *k == key) {
                let frame = self.cache.remove(pos).unwrap();
                self.cache.push_back(frame);
                return None;
            }
            Some(key)
        }) else { return; };
        let is_prefetch_only = !visible.contains(&key.page);
        let drop_win = w.window_handle();
        self.loading = Some(key);
        let task = work(self.worker.clone(), cx, move |worker| {
            let f = worker.run(|e| e.render(key.page, f64::from(key.scale) / 10_000.))?;
            let len = f.pixels.len();
            let data = image::RgbaImage::from_raw(f.width, f.height, f.pixels).ok_or("无效 PDF 图像")?;
            Ok((Arc::new(RenderImage::new(vec![image::Frame::new(data)])), len))
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, move |this, cx| {
                this.loading = None;
                if this.document == key.document {
                    match result {
                        Ok((image, len)) => {
                            let (visible, prefetch) = this.visible_and_prefetch_pages();
                            let max_entries = 10.max(visible.len() + 2);
                            let protected_bytes: usize = this
                                .cache
                                .iter()
                                .filter(|(k, _, _)| {
                                    k.document == key.document
                                        && k.page != key.page
                                        && prefetch.contains(&k.page)
                                })
                                .map(|(_, _, n)| *n)
                                .sum();
                            if is_prefetch_only && protected_bytes + len > MAX_CACHE_BYTES {
                                let _ = drop_win.update(cx, |_, win, cx| cx.drop_image(image, Some(win)));
                                cx.notify();
                                return;
                            }
                            let mut idx = 0;
                            while idx < this.cache.len() {
                                if this.cache[idx].0.document == key.document && this.cache[idx].0.page == key.page {
                                    if let Some((_, old, _)) = this.cache.remove(idx) {
                                        let _ = drop_win.update(cx, |_, win, cx| cx.drop_image(old, Some(win)));
                                    }
                                } else {
                                    idx += 1;
                                }
                            }
                            while this.cache.len() >= max_entries
                                || this.cache.iter().map(|(_, _, n)| *n).sum::<usize>() + len > MAX_CACHE_BYTES
                            {
                                let evict_idx = this
                                    .cache
                                    .iter()
                                    .position(|(k, _, _)| !prefetch.contains(&k.page))
                                    .or_else(|| this.cache.iter().position(|(k, _, _)| !visible.contains(&k.page)));
                                let Some(evict_idx) = evict_idx else {
                                    break;
                                };
                                if let Some((_, old, _)) = this.cache.remove(evict_idx) {
                                    let _ = drop_win.update(cx, |_, win, cx| cx.drop_image(old, Some(win)));
                                } else {
                                    break;
                                }
                            }
                            this.cache.push_back((key, image, len));
                        }
                        Err(e) => {
                            this.render_errors.insert(key, e);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn styled_annotation(&self, a: &Annotation) -> Annotation {
        let mut a = a.clone();
        if let Some(color) = self.colors.get(&a.id) {
            a.background_color_hex = (*color).into();
        }
        a
    }

    pub(super) fn all_annotations(&self) -> Vec<Annotation> {
        self.content
            .rows
            .iter()
            .filter_map(|r| self.content.annotations.get(&r.annotation_unique_id))
            .map(|a| self.styled_annotation(a))
            .chain(self.labels.iter().cloned())
            .collect()
    }

    fn local_on(&self, page_idx: usize, position: Point<Pixels>) -> Option<Coord> {
        let bounds = self.page_bounds.borrow().get(&page_idx).copied()?;
        let origin = bounds.origin;
        Some([f64::from(f32::from(position.x - origin.x)), f64::from(f32::from(position.y - origin.y))].map(|p| p / (BASE_SCALE * self.zoom)))
    }

    fn mouse_down(&mut self, page_idx: usize, e: &MouseDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy || !self.page_bounds.borrow().get(&page_idx).is_some_and(|b| b.contains(&e.position)) { return; }
        let Some(p) = self.local_on(page_idx, e.position) else { return; };
        let Some(page) = self.pages.get(page_idx) else { return; };
        if self.page != page_idx {
            self.page = page_idx;
            self.page_input.update(cx, |s, cx| s.set_value((page_idx + 1).to_string(), w, cx));
        }
        let pdf = page.to_pdf(p);
        let page_rows = self.annots_by_page.get(&page_idx);
        let find_annot = |i: usize| {
            self.content
                .rows
                .get(i)
                .and_then(|r| self.content.annotations.get(&r.annotation_unique_id))
        };
        let hit = page_rows.and_then(|rows| {
            rows.iter()
                .rev()
                .filter_map(|&i| find_annot(i).map(|a| (i, a)))
                .find_map(|(i, a)| {
                    let ([x, y], [width, height]) = page.display_box(a);
                    (p[0] >= x && p[0] <= x + width && p[1] >= y && p[1] <= y + height)
                        .then_some((i, DragKind::Box))
                })
                .or_else(|| {
                    rows.iter()
                        .rev()
                        .filter_map(|&i| find_annot(i).map(|a| (i, a)))
                        .find_map(|(i, a)| {
                            if !a.callout.callout_enabled {
                                return None;
                            }
                            let (start, anchor, tail) = a.callout_geometry();
                            let near = |x, y| {
                                segment_distance(p, page.to_display(x), page.to_display(y))
                                    <= 6. / (BASE_SCALE * self.zoom)
                            };
                            (near(start, anchor) || tail.windows(2).any(|s| near(s[0], s[1])))
                                .then_some((i, DragKind::Callout))
                        })
                })
        });
        if let Some((i, kind)) = hit {
            if self.select(i, false, w, cx) && self.edit_pdf {
                let id = self.content.rows[i].annotation_unique_id.clone();
                if let Some(a) = self.content.annotations.get(&id).filter(|a| a.page_index == page_idx) {
                    self.drag = Some(Drag { id, start: pdf, original: a.clone(), candidate: a.clone(), kind });
                }
            }
        } else if self.edit_pdf && e.click_count == 2 {
            self.new_row(Some((page_idx, p)), w, cx);
        }
    }

    pub(super) fn update_annotation_drag(&mut self, e: &MouseMoveEvent, w: &mut Window, cx: &mut Context<Self>) {
        let Some(page_idx) = self.drag.as_ref().map(|d| d.original.page_index) else { return; };
        if e.pressed_button != Some(MouseButton::Left) { self.finish_drag(w, cx); return; }
        let Some(p) = self.local_on(page_idx, e.position) else { return; };
        let Some(page) = self.pages.get(page_idx) else { return; };
        let pdf = page.to_pdf(p);
        let drag = self.drag.as_mut().unwrap();
        let [dx, dy] = [pdf[0] - drag.start[0], pdf[1] - drag.start[1]];
        if dx.hypot(dy) * BASE_SCALE * self.zoom < 3. && drag.candidate == drag.original { return; }
        match drag.kind {
            DragKind::Box => {
                drag.candidate.pdf_x = drag.original.pdf_x + dx;
                drag.candidate.pdf_y = drag.original.pdf_y + dy;
                page.clamp(&mut drag.candidate);
            }
            DragKind::Callout => {
                let c = &mut drag.candidate.callout;
                let initial = &drag.original.callout;
                c.callout_x = initial.callout_x + dx;
                c.callout_y1 = initial.callout_y1 + dy;
                c.callout_y2 = initial.callout_y2 + dy;
            }
        }
        cx.notify();
    }

    pub(super) fn mouse_move(&mut self, e: &MouseMoveEvent, w: &mut Window, cx: &mut Context<Self>) {
        if self.scrub.is_some() {
            self.move_scrub(e, w, cx);
            return;
        }
        if self.dock_split.is_some() || self.dock_drag.is_some() {
            let pointer = self.pointer_to_dock(w, e.position, false);
            if self.dock_split.is_some() {
                self.update_split_drag(pointer, cx);
            } else {
                self.update_header_drag(pointer, cx);
            }
            return;
        }
        self.update_annotation_drag(e, w, cx);
    }

    pub(super) fn finish_drag(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.take() else { return; };
        if drag.original == drag.candidate { return; }
        let Some(i) = self.content.rows.iter().position(|r| r.annotation_unique_id == drag.id) else { return; };
        self.record();
        let row = &mut self.content.rows[i];
        row.x = drag.candidate.pdf_x.round() as i32;
        row.y = drag.candidate.pdf_y.round() as i32;
        if matches!(drag.kind, DragKind::Callout) {
            row.callout.clone_from(&drag.candidate.callout);
        }
        self.content.annotations.insert(drag.id, drag.candidate);
        self.restyle();
        self.push_grid_rows(w, cx);
        self.set_selected(Some(i), w, cx);
        self.message("已移动注释，可撤销。", false, cx);
    }

    // ---- Domain offset scrub controls ------------------------------------

    fn sync_domain_input(&self, axis: usize, w: &mut Window, cx: &mut Context<Self>) {
        let text = self.domain_offsets[axis].to_string();
        let input = self.domain_inputs[axis].clone();
        if input.read(cx).value().as_ref() != text {
            input.update(cx, |s, cx| s.set_value(text, w, cx));
        }
    }

    fn apply_domain_offset(&mut self, axis: usize, value: i32, w: &mut Window, cx: &mut Context<Self>) -> bool {
        let value = value.clamp(0, settings::MAX_DOMAIN_OFFSET);
        if self.domain_offsets[axis] == value { return false; }
        self.domain_offsets[axis] = value;
        self.sync_domain_input(axis, w, cx);
        self.reposition_domain_labels();
        cx.notify();
        true
    }

    fn save_domain_offset_settings(&mut self, cx: &mut Context<Self>) {
        match settings::save_domain_offsets(self.domain_offsets) {
            Ok(()) => self.message("Domain 注释位置已更新。", false, cx),
            Err(err) => self.message(format!("设置已更新，但配置保存失败：{err}"), true, cx),
        }
    }

    fn commit_domain_offset(&mut self, axis: usize, value: i32, w: &mut Window, cx: &mut Context<Self>) {
        if self.apply_domain_offset(axis, value, w, cx) {
            self.save_domain_offset_settings(cx);
        } else {
            self.sync_domain_input(axis, w, cx);
        }
    }

    pub(super) fn commit_domain_input(&mut self, axis: usize, announce_invalid: bool, w: &mut Window, cx: &mut Context<Self>) {
        if self.scrub.is_some_and(|s| s.axis == axis && s.active) { return; }
        let input = self.domain_inputs[axis].clone();
        let text = input.read(cx).value().trim().to_owned();
        match text.parse::<f64>() {
            Ok(number) if number.is_finite() => self.commit_domain_offset(axis, number.round() as i32, w, cx),
            _ => {
                self.sync_domain_input(axis, w, cx);
                if announce_invalid {
                    self.message("Domain 注释偏移必须是 0–1000 之间的数字。", true, cx);
                }
            }
        }
    }

    fn scrub_down(&mut self, axis: usize, e: &MouseDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy || e.button != MouseButton::Left { return; }
        if e.click_count == 2 {
            self.scrub = None;
            self.commit_domain_offset(axis, settings::DEFAULT_DOMAIN_OFFSET, w, cx);
            return;
        }
        // Flush any un-committed typed value before capturing the scrub start offset.
        self.commit_domain_input(axis, false, w, cx);
        let current = self.domain_offsets[axis];
        let x = f32::from(e.position.x);
        self.scrub = Some(ScrubDrag {
            axis,
            press_x: x,
            last_x: x,
            start: current,
            raw: f64::from(current),
            active: false,
            value: current,
        });
    }

    fn move_scrub(&mut self, e: &MouseMoveEvent, w: &mut Window, cx: &mut Context<Self>) {
        if e.pressed_button != Some(MouseButton::Left) {
            self.finish_scrub(w, cx);
            return;
        }
        let Some(mut scrub) = self.scrub else { return; };
        let x = f32::from(e.position.x);
        if !scrub.active {
            let travel = x - scrub.press_x;
            if travel.abs() < 3. { return; }
            scrub.active = true;
            scrub.last_x = scrub.press_x + travel.signum() * 3.;
        }
        let amount = if e.modifiers.shift { 10. } else { 1. };
        scrub.raw += f64::from(x - scrub.last_x) / 2. * amount;
        scrub.last_x = x;
        let snapped = (scrub.raw / amount).round() * amount;
        let value = snapped.clamp(0., f64::from(settings::MAX_DOMAIN_OFFSET)) as i32;
        if value == scrub.value {
            self.scrub = Some(scrub);
            return;
        }
        self.scrub = Some(ScrubDrag { value, ..scrub });
        self.apply_domain_offset(scrub.axis, value, w, cx);
    }

    pub(super) fn finish_scrub(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(scrub) = self.scrub.take() else { return; };
        if scrub.active {
            self.sync_domain_input(scrub.axis, w, cx);
            if scrub.value != scrub.start {
                self.save_domain_offset_settings(cx);
            }
        } else {
            self.domain_inputs[scrub.axis].update(cx, |s, cx| {
                s.focus(w, cx);
                s.select_all(w, cx);
            });
            cx.notify();
        }
    }

    pub(super) fn preview(&self, w: &Window, theme: &UiTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let enabled = !self.busy && !self.pages.is_empty();
        let outline_fg = btn_fg(theme, ButtonVariant::Outline);
        let ghost_fg = btn_fg(theme, ButtonVariant::Ghost);
        let controls = div()
            .flex_none()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .px_3()
            .py(px(6.))
            .bg(theme.colors.card)
            .border_b_1()
            .border_color(theme.colors.border)
            .child(
                Button::new("previous")
                    .variant(ButtonVariant::Outline)
                    .size(ButtonSize::IconXs)
                    .aria_label("上一页")
                    .disabled(!enabled || self.page == 0)
                    .on_click(cx.listener(|s, _, w, cx| s.set_page(s.page.saturating_sub(1), w, cx)))
                    .child(icon_svg(LucideIcon::ChevronLeft, 14., outline_fg)),
            )
            .child(
                div().w(px(56.)).child(
                    Input::new(&self.page_input)
                        .aria_label("页码")
                        .disabled(!enabled)
                        .h(px(26.))
                        .text_size(px(12.)),
                ),
            )
            .child(muted(format!("/ {}", self.pages.len()), theme))
            .child(
                Button::new("next")
                    .variant(ButtonVariant::Outline)
                    .size(ButtonSize::IconXs)
                    .aria_label("下一页")
                    .disabled(!enabled || self.page + 1 >= self.pages.len())
                    .on_click(cx.listener(|s, _, w, cx| s.set_page(s.page + 1, w, cx)))
                    .child(icon_svg(LucideIcon::ChevronRight, 14., outline_fg)),
            )
            .child(Separator::new("sep-pdf-nav").vertical().h(px(16.)))
            .child(
                Button::new("zoom-out")
                    .variant(ButtonVariant::Outline)
                    .size(ButtonSize::IconXs)
                    .aria_label("缩小")
                    .disabled(!enabled || self.zoom <= 0.25)
                    .on_click(cx.listener(|s, _, w, cx| s.set_zoom(s.zoom / 1.25, None, false, w, cx)))
                    .child(icon_svg(LucideIcon::ZoomOut, 13., outline_fg)),
            )
            .child(
                Button::new("zoom-reset")
                    .variant(ButtonVariant::Ghost)
                    .size(ButtonSize::Xs)
                    .aria_label("重置缩放")
                    .disabled(!enabled)
                    .label(format!("{}%", (self.zoom * 100.).round()))
                    .on_click(cx.listener(|s, _, w, cx| s.set_zoom(1., None, false, w, cx))),
            )
            .child(
                Button::new("zoom-in")
                    .variant(ButtonVariant::Outline)
                    .size(ButtonSize::IconXs)
                    .aria_label("放大")
                    .disabled(!enabled || self.zoom >= 4.)
                    .on_click(cx.listener(|s, _, w, cx| s.set_zoom(s.zoom * 1.25, None, false, w, cx)))
                    .child(icon_svg(LucideIcon::ZoomIn, 13., outline_fg)),
            )
            .child(
                Button::new("fit")
                    .variant(ButtonVariant::Outline)
                    .size(ButtonSize::Xs)
                    .aria_label("适页")
                    .disabled(!enabled)
                    .on_click(cx.listener(|s, _, w, cx| s.fit_page(w, cx)))
                    .child(button_content(LucideIcon::Maximize2, "适页", ghost_fg)),
            )
            .child(Separator::new("sep-pdf-zoom").vertical().h(px(16.)))
            .child(
                Toggle::new("pdf-edit")
                    .variant(ToggleVariant::Outline)
                    .size(ToggleSize::Sm)
                    .aria_label("拖动编辑")
                    .pressed(self.edit_pdf)
                    .disabled(!enabled)
                    .h(px(24.))
                    .px(px(8.))
                    .text_size(px(12.))
                    .on_change(cx.listener(|s, pressed, _, cx| {
                        s.edit_pdf = *pressed;
                        cx.notify();
                    }))
                    .child(button_content(
                        LucideIcon::Move,
                        if self.edit_pdf { "拖动：开" } else { "拖动：关" },
                        if self.edit_pdf { theme.colors.accent_foreground } else { theme.colors.muted_foreground },
                    )),
            );
        let mut viewport = div()
            .id("paper-scroll")
            .size_full()
            .overflow_scroll()
            .track_scroll(&self.page_scroll)
            .bg(theme.colors.muted);
        let mut visible_error: Option<String> = None;
        if !self.pages.is_empty() {
            let scale = BASE_SCALE * self.zoom;
            let (dom_range, visible, slots_snapshot, content_width, content_height) =
                self.page_layout_cached(|slots, cw, ch| {
                    let view_top = (-f32::from(self.page_scroll.offset().y)).max(0.);
                    let view_bottom = view_top + f32::from(self.page_scroll.bounds().size.height).max(0.);
                    let dr = visible_page_range(slots, view_top, view_bottom, 240.0, self.page);
                    let vis = visible_page_range(slots, view_top, view_bottom, 0.0, self.page);
                    (dr.clone(), vis, slots[dr].to_vec(), cw, ch)
                });
            let first_page_idx = dom_range.start;
            self.page_bounds.borrow_mut().retain(|p, _| dom_range.contains(p));

            let selected = self.selected.and_then(|i| self.content.rows.get(i)).map(|r| r.annotation_unique_id.as_str());
            let paper_shadow = vec![BoxShadow {
                color: rgba(0x0000_0016).into(),
                offset: point(px(0.), px(2.)),
                blur_radius: px(6.),
                spread_radius: px(0.),
                inset: false,
            }];

            let mut stack = div()
                .id("paper-stack")
                .flex()
                .flex_col()
                .items_center()
                .min_w_full()
                .min_h_full()
                .w(px(content_width))
                .py(px(GUTTER))
                .px(px(GUTTER))
                .gap(px(PAGE_GAP))
                .on_scroll(cx.listener(Self::on_pdf_scroll))
                .on_pinch(cx.listener(Self::on_pdf_pinch));

            if !slots_snapshot.is_empty() && first_page_idx > 0 {
                let top_h = (slots_snapshot[0].top - GUTTER - PAGE_GAP).max(0.0);
                stack = stack.child(div().flex_none().w(px(1.)).h(px(top_h)));
            }

            for (offset_i, page_idx) in dom_range.clone().enumerate() {
                let slot = slots_snapshot[offset_i];
                let page = &self.pages[page_idx];
                let key = self.render_key_for(page_idx, w).unwrap();
                let exact = self.cache.iter().find(|(k, _, _)| *k == key);
                let cached = exact.or_else(|| self.cache.iter().rev().find(|(k, _, _)| k.document == key.document && k.page == key.page));
                let current_error = self.render_errors.get(&key);
                if visible_error.is_none() && visible.contains(&page_idx) {
                    if let Some(err) = current_error {
                        visible_error = Some(err.clone());
                    }
                }
                let bounds_map = self.page_bounds.clone();
                let page_annots: Vec<(&Annotation, Option<&'static str>)> = self
                    .annots_by_page
                    .get(&page_idx)
                    .map(|rows| {
                        rows.iter()
                            .filter_map(|&ri| {
                                let row = self.content.rows.get(ri)?;
                                let a = self.content.annotations.get(&row.annotation_unique_id)?;
                                let target = self
                                    .drag
                                    .as_ref()
                                    .filter(|d| d.id == a.id)
                                    .map_or(a, |d| &d.candidate);
                                let bg = self.colors.get(&target.id).copied();
                                Some((target, bg))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let strokes: Vec<_> = page_annots
                    .iter()
                    .filter(|(a, _)| a.callout.callout_enabled)
                    .map(|(a, _)| {
                        let (start, anchor, tail) = a.callout_geometry();
                        (
                            color(&a.font_color_hex, 0),
                            [start, anchor].map(|p| page.to_display(p)),
                            tail.into_iter().map(|p| page.to_display(p)).collect::<Vec<_>>(),
                        )
                    })
                    .collect();
                let mut paper = div()
                    .id(("paper", page_idx))
                    .relative()
                    .flex_none()
                    .w(px(slot.width))
                    .h(px(slot.height))
                    .overflow_hidden()
                    .bg(rgb(0xffffff))
                    .border_1()
                    .border_color(theme.colors.border)
                    .rounded(px(2.))
                    .shadow(paper_shadow.clone())
                    .on_mouse_down(MouseButton::Left, cx.listener(move |s, e, w, cx| s.mouse_down(page_idx, e, w, cx)));
                if let Some((_, image, _)) = cached {
                    paper = paper.child(img(image.clone()).absolute().top_0().left_0().size_full().object_fit(ObjectFit::Fill));
                }
                paper = paper.child(
                    canvas(
                        move |bounds, _, _| {
                            bounds_map.borrow_mut().insert(page_idx, bounds);
                        },
                        move |bounds, _, w, _| {
                            for (color, line, tail) in strokes {
                                for path in [&line[..], &tail[..]] {
                                    let mut builder = PathBuilder::stroke(px((scale as f32).max(1.)));
                                    let p = |[x, y]: Coord| bounds.origin + point(px((x * scale) as f32), px((y * scale) as f32));
                                    if let Some((&first, rest)) = path.split_first() {
                                        builder.move_to(p(first));
                                        for &next in rest {
                                            builder.line_to(p(next));
                                        }
                                        if let Ok(path) = builder.build() {
                                            w.paint_path(path, color);
                                        }
                                    }
                                }
                            }
                        },
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
                );
                let selected_annot = page_annots.iter().find(|(a, _)| selected == Some(a.id.as_str()));
                paper = paper.children(
                    page_annots
                        .iter()
                        .filter(|(a, _)| selected != Some(a.id.as_str()))
                        .map(|&(a, bg)| annotation_element(a, bg, page, scale, false)),
                );
                if let Some(idxs) = self.labels_by_page.get(&page_idx) {
                    paper = paper.children(
                        idxs.iter()
                            .filter_map(|&i| self.labels.get(i))
                            .map(|a| annotation_element(a, None, page, scale, false)),
                    );
                }
                paper = paper.when_some(selected_annot, |d, &(a, bg)| d.child(annotation_element(a, bg, page, scale, true)));
                if cached.is_none() && current_error.is_none() {
                    paper = paper.child(
                        div()
                            .absolute()
                            .top_4()
                            .left_4()
                            .px_3()
                            .py(px(6.))
                            .rounded(theme.radius.md)
                            .bg(theme.colors.popover)
                            .border_1()
                            .border_color(theme.colors.border)
                            .shadow(theme.shadows.sm.to_vec())
                            .child(muted("正在渲染…", theme)),
                    );
                }
                stack = stack.child(paper);
            }
            if let Some(&last_vis) = slots_snapshot.last()
                && dom_range.end < self.pages.len()
            {
                let bottom_h = (content_height - GUTTER - (last_vis.top + last_vis.height) - PAGE_GAP).max(0.0);
                stack = stack.child(div().flex_none().w(px(1.)).h(px(bottom_h)));
            }
            viewport = viewport.child(stack);
        } else {
            let open_fg = btn_fg(theme, ButtonVariant::Default);
            viewport = viewport.child(
                div().size_full().flex().items_center().justify_center().child(
                    Empty::new()
                        .header(
                            EmptyHeader::new()
                                .media(
                                    EmptyMedia::new()
                                        .with_variant(EmptyMediaVariant::Icon)
                                        .child(icon_svg(LucideIcon::FileText, 18., theme.colors.muted_foreground)),
                                )
                                .title(EmptyTitle::new().child("PDF 预览"))
                                .description(EmptyDescription::new().child("打开 PDF 后，可选择、拖动或双击空白处添加注释。")),
                        )
                        .content(
                            EmptyContent::new().child(
                                Button::new("empty-open")
                                    .variant(ButtonVariant::Default)
                                    .size(ButtonSize::Sm)
                                    .aria_label("打开 PDF")
                                    .disabled(self.busy)
                                    .on_click(cx.listener(|s, _, w, cx| s.file_action(FileAction::Open, w, cx)))
                                    .child(button_content(LucideIcon::FolderOpen, "打开 PDF", open_fg)),
                            ),
                        ),
                ),
            );
        }
        let mut viewport_wrap = div().relative().flex_1().min_h_0().min_w_0().child(viewport);
        if !self.pages.is_empty() {
            viewport_wrap = viewport_wrap.child(scroll_area_scrollbar_for("paper-v-scroll", &self.page_scroll, cx));
        }
        if let Some(err) = visible_error {
            let control = theme.control();
            viewport_wrap = viewport_wrap.child(
                div()
                    .absolute()
                    .top_2()
                    .left_2()
                    .right_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .p_2()
                    .rounded(theme.radius.md)
                    .border_1()
                    .border_color(control.destructive_border)
                    .bg(control.destructive_background)
                    .text_color(theme.colors.destructive)
                    .child(
                        Button::new("rerender")
                            .variant(ButtonVariant::Outline)
                            .size(ButtonSize::Xs)
                            .disabled(self.busy)
                            .label("重试")
                            .on_click(cx.listener(|s, _, w, cx| {
                                s.render_errors.clear();
                                s.ensure_render(w, cx);
                                cx.notify();
                            })),
                    )
                    .child(div().min_w_0().truncate().text_size(px(12.)).child(err)),
            );
        }
        div().min_w_0().min_h_0().flex_1().flex().flex_col().child(controls).child(viewport_wrap)
    }
}
