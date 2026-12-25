//! Two-pane dock host, splitters, edge-drop indicators, and floating window lifecycle.

use gpui_icons::LucideIcon;
use gpui_kit::{prelude::*, *};
use gpuicn::{
    button::{Button, ButtonSize, ButtonVariant},
    theme::UiTheme,
    title_bar::{TitleBar, title_bar_options, title_bar_window_options},
};

use crate::{
    dock::{self, DockLayout, DockSide, DockState},
    settings,
};

use super::{
    Workspace,
    dialogs::{app_logo, icon_svg},
};

/// The two docks of the workspace, mirroring Avalonia's `PanelDock` / `PdfDock`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DockId {
    Panel,
    Pdf,
}

impl DockId {
    pub const ALL: [DockId; 2] = [DockId::Panel, DockId::Pdf];

    pub fn index(self) -> usize {
        match self {
            DockId::Panel => 0,
            DockId::Pdf => 1,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            DockId::Panel => "注释信息",
            DockId::Pdf => "PDF 预览",
        }
    }
}

pub(super) struct SplitDrag {
    pub dock: DockId,
    pub horizontal: bool,
    pub origin: f64,
    pub initial: f64,
    pub total: f64,
    pub current: f64,
    pub min: f64,
}

pub(super) struct HeaderDrag {
    pub dock: DockId,
    pub from_floating: bool,
    pub press: (f64, f64),
    pub pointer: (f64, f64),
    pub active: bool,
    pub preview: Option<DockSide>,
}

pub(super) struct FloatingWindow {
    pub dock: DockId,
    pub window: AnyWindowHandle,
}

impl Workspace {
    pub(super) fn dock(&self, id: DockId) -> &DockState {
        &self.docks[id.index()]
    }

    pub(super) fn save_dock_settings(&self) {
        let _ = settings::save_saved(&self.docks[0], &self.docks[1]);
    }

    fn dock_area_rect(&self) -> dock::Rect {
        let bounds = self.dock_area.get();
        let w = f64::from(f32::from(bounds.size.width));
        let h = f64::from(f32::from(bounds.size.height));
        dock::Rect::new(4., 4., (w - 8.).max(0.), (h - 8.).max(0.))
    }

    pub(super) fn pointer_to_dock(&self, window: &Window, position: Point<Pixels>, from_floating: bool) -> (f64, f64) {
        let (mut x, mut y) = (f64::from(f32::from(position.x)), f64::from(f32::from(position.y)));
        if from_floating {
            let floating = window.bounds();
            let main = self.main_bounds;
            x += f64::from(f32::from(floating.origin.x)) - f64::from(f32::from(main.origin.x));
            y += f64::from(f32::from(floating.origin.y)) - f64::from(f32::from(main.origin.y));
        }
        let origin = self.dock_area.get().origin;
        (x - f64::from(f32::from(origin.x)), y - f64::from(f32::from(origin.y)))
    }

    fn dock_splitter_down(&mut self, dock: DockId, e: &MouseDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let area = self.dock_area_rect();
        let layout = dock::layout_rects(area, self.dock(dock), None);
        if layout.splitter.is_none() { return; }
        let origin = self.dock_area.get().origin;
        let x = f64::from(f32::from(e.position.x - origin.x));
        let y = f64::from(f32::from(e.position.y - origin.y));
        let coord = if layout.horizontal { x } else { y };
        self.dock_split = Some(SplitDrag {
            dock,
            horizontal: layout.horizontal,
            origin: coord,
            initial: layout.first,
            total: layout.usable,
            current: layout.first,
            min: layout.min,
        });
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn update_split_drag(&mut self, pointer: (f64, f64), cx: &mut Context<Self>) {
        let Some(drag) = self.dock_split.as_mut() else { return; };
        let coord = if drag.horizontal { pointer.0 } else { pointer.1 };
        let raw = drag.initial + (coord - drag.origin);
        let current = dock::drag_size(raw, drag.total, drag.min);
        if (current - drag.current).abs() > 0.01 {
            drag.current = current;
            cx.notify();
        }
    }

    fn dock_header_down(&mut self, dock: DockId, from_floating: bool, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if e.click_count == 2 {
            if from_floating {
                if !window.is_maximized() { window.zoom_window(); }
            } else {
                self.toggle_dock_floating(dock, window, cx);
            }
            cx.stop_propagation();
            return;
        }
        if from_floating && window.is_maximized() {
            cx.stop_propagation();
            return;
        }
        let pointer = self.pointer_to_dock(window, e.position, from_floating);
        self.dock_drag = Some(HeaderDrag { dock, from_floating, press: pointer, pointer, active: false, preview: None });
        cx.stop_propagation();
    }

    pub(super) fn update_header_drag(&mut self, pointer: (f64, f64), cx: &mut Context<Self>) {
        if self.dock_drag.is_none() { return; }
        let area = self.dock_area_rect();
        let mut preview = None;
        for side in DockSide::ALL {
            if dock::indicator_rect(area, side).contains(pointer.0, pointer.1) {
                preview = Some(side);
            }
        }
        let Some(drag) = self.dock_drag.as_mut() else { return; };
        drag.pointer = pointer;
        if !drag.active {
            if (pointer.0 - drag.press.0).abs() < 8. && (pointer.1 - drag.press.1).abs() < 8. {
                return;
            }
            drag.active = true;
        }
        drag.preview = preview;
        cx.notify();
    }

    pub(super) fn finish_dock_pointer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(drag) = self.dock_split.take() {
            let state = &mut self.docks[drag.dock.index()];
            let ratio = dock::ratio_from_drag(drag.current, drag.total, drag.min, state.side);
            if drag.horizontal { state.horizontal_ratio = ratio; } else { state.vertical_ratio = ratio; }
            self.save_dock_settings();
            cx.notify();
        }
        let Some(drag) = self.dock_drag.take() else { return; };
        if !drag.active { return; }
        match drag.preview {
            Some(side) => {
                if drag.dock == DockId::Pdf {
                    let panel_was_floating = self.docks[DockId::Panel.index()].layout == DockLayout::Floating;
                    self.docks[DockId::Pdf.index()].restore_docked();
                    self.docks[DockId::Panel.index()].dock_to(side.swap_for_host());
                    self.close_floating(DockId::Pdf, window, cx);
                    if panel_was_floating {
                        self.close_floating(DockId::Panel, window, cx);
                    }
                } else {
                    let was_floating = self.docks[DockId::Panel.index()].layout == DockLayout::Floating;
                    self.docks[DockId::Panel.index()].dock_to(side);
                    if was_floating {
                        self.close_floating(DockId::Panel, window, cx);
                    }
                }
            }
            None if !drag.from_floating => {
                self.docks[drag.dock.index()].set_layout(DockLayout::Floating);
                self.open_floating(drag.dock, window, cx);
            }
            None => {}
        }
        self.save_dock_settings();
        cx.notify();
    }

    pub(super) fn pointer_up(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.finish_scrub(w, cx);
        self.finish_dock_pointer(w, cx);
        self.finish_drag(w, cx);
    }

    fn toggle_dock_floating(&mut self, dock: DockId, window: &mut Window, cx: &mut Context<Self>) {
        let state = &mut self.docks[dock.index()];
        state.toggle_floating();
        if state.layout == DockLayout::Floating {
            self.open_floating(dock, window, cx);
        } else {
            self.close_floating(dock, window, cx);
        }
        self.save_dock_settings();
        cx.notify();
    }

    fn open_floating(&mut self, dock: DockId, window: &mut Window, cx: &mut Context<Self>) {
        if self.floating.iter().any(|f| f.dock == dock) || self.pending_floating[dock.index()] {
            return;
        }
        self.pending_floating[dock.index()] = true;
        let state = self.docks[dock.index()].clone();
        let width = state.floating_width.clamp(dock::FLOATING_MIN_WIDTH, 10_000.);
        let height = state.floating_height.clamp(dock::FLOATING_MIN_HEIGHT, 10_000.);
        let displays = dock::display_rects(cx);
        let (x, y) = match (state.floating_x, state.floating_y) {
            (Some(x), Some(y)) if dock::floating_visible(&displays, x, y) => (x, y),
            _ => {
                let main = self.main_bounds;
                let cx0 = f64::from(f32::from(main.origin.x)) + f64::from(f32::from(main.size.width)) / 2. - width / 2.;
                let cy0 = f64::from(f32::from(main.origin.y)) + f64::from(f32::from(main.size.height)) / 2. - height / 2.;
                (cx0.round() as i32, cy0.round() as i32)
            }
        };
        let bounds = Bounds { origin: point(px(x as f32), px(y as f32)), size: size(px(width as f32), px(height as f32)) };
        let window_bounds = if state.floating_maximized {
            WindowBounds::Maximized(bounds)
        } else {
            WindowBounds::Windowed(bounds)
        };
        let options = WindowOptions {
            window_bounds: Some(window_bounds),
            window_min_size: Some(size(px(dock::FLOATING_MIN_WIDTH as f32), px(dock::FLOATING_MIN_HEIGHT as f32))),
            titlebar: Some(TitlebarOptions {
                title: Some(dock.title().into()),
                ..title_bar_options()
            }),
            ..title_bar_window_options()
        };
        let workspace = cx.entity();
        let task = cx.open_window(options, move |window, cx| {
            cx.new(|cx| FloatingPane::new(workspace.clone(), dock, window, cx))
        });
        cx.spawn_in(window, async move |view, cx| {
            let handle = task.await.ok();
            let _ = view.update_in(cx, move |this, _window, cx| {
                this.pending_floating[dock.index()] = false;
                let Some(handle) = handle else {
                    if this.docks[dock.index()].layout == DockLayout::Floating {
                        this.docks[dock.index()].restore_docked();
                        this.save_dock_settings();
                        cx.notify();
                    }
                    return;
                };
                let any: AnyWindowHandle = handle.into();
                if this.docks[dock.index()].layout != DockLayout::Floating {
                    let _ = any.update(cx, |_, window, _| window.remove_window());
                } else {
                    if let Ok((bounds, maximized)) = any.update(cx, |_, window, _| (window.window_bounds(), window.is_maximized())) {
                        this.on_floating_bounds(dock, bounds, maximized, cx);
                    }
                    this.floating.push(FloatingWindow { dock, window: any });
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn close_floating(&mut self, dock: DockId, current: &mut Window, cx: &mut Context<Self>) {
        if let Some(pos) = self.floating.iter().position(|f| f.dock == dock) {
            let entry = self.floating.remove(pos);
            Self::remove_window_handle(entry.window, current, cx);
        }
    }

    pub(super) fn close_all_floating(&mut self, current: &mut Window, cx: &mut Context<Self>) {
        for entry in self.floating.drain(..) {
            Self::remove_window_handle(entry.window, current, cx);
        }
    }

    fn remove_window_handle(handle: AnyWindowHandle, current: &mut Window, cx: &mut Context<Self>) {
        if handle.window_id() == current.window_handle().window_id() {
            current.remove_window();
        } else {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    }

    pub(super) fn on_window_closed(&mut self, id: WindowId, cx: &mut Context<Self>) {
        if let Some(pos) = self.floating.iter().position(|f| f.window.window_id() == id) {
            let entry = self.floating.remove(pos);
            if entry.dock == DockId::Pdf {
                self.loading = None;
                self.zoom_debouncing = false;
                self.drag = None;
            }
            self.dock_drag = None;
            self.docks[entry.dock.index()].restore_docked();
            self.save_dock_settings();
            cx.notify();
        }
    }

    fn on_floating_bounds(&mut self, dock: DockId, bounds: WindowBounds, maximized: bool, _cx: &mut Context<Self>) {
        if self.docks[dock.index()].layout != DockLayout::Floating { return; }
        let state = &mut self.docks[dock.index()];
        match bounds {
            WindowBounds::Windowed(b) => {
                state.floating_x = Some(f64::from(f32::from(b.origin.x)).round() as i32);
                state.floating_y = Some(f64::from(f32::from(b.origin.y)).round() as i32);
                state.floating_width = f64::from(f32::from(b.size.width));
                state.floating_height = f64::from(f32::from(b.size.height));
                state.floating_maximized = false;
            }
            WindowBounds::Maximized(_) => state.floating_maximized = true,
            WindowBounds::Fullscreen(_) => state.floating_maximized = maximized,
        }
    }

    /// Re-open floating windows for docks restored in the floating layout.
    pub fn restore_floating_windows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for dock in DockId::ALL {
            if self.docks[dock.index()].layout == DockLayout::Floating && !self.floating.iter().any(|f| f.dock == dock) {
                self.open_floating(dock, window, cx);
            }
        }
    }

    pub(super) fn dock_area(&self, w: &mut Window, theme: &UiTheme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let bounds_cell = self.dock_area.clone();
        div()
            .id("dock-area")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .mx(px(10.))
            .mt(px(8.))
            .mb(px(8.))
            .bg(theme.colors.muted.opacity(0.45))
            .border_1()
            .border_color(theme.colors.border)
            .rounded(theme.radius.xl)
            .overflow_hidden()
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .child(canvas(move |bounds, _, _| bounds_cell.set(bounds), |_, _, _, _| {}).absolute().top_0().left_0().size_full())
                    .child(self.dock_scene(w, theme, cx)),
            )
    }

    fn dock_scene(&self, w: &mut Window, theme: &UiTheme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let area = self.dock_area_rect();
        let panel_state = self.dock(DockId::Panel);
        let panel_override = self.dock_split.as_ref().filter(|d| d.dock == DockId::Panel).map(|d| d.current);
        let layout = dock::layout_rects(area, panel_state, panel_override);
        let dragging = self.dock_drag.as_ref().filter(|d| d.active).map(|d| d.dock);

        let mut content = div().absolute().top(px(4.)).left(px(4.)).right(px(4.)).bottom(px(4.)).flex();
        let split_visible = panel_state.layout != DockLayout::Floating && panel_state.pane_open;
        if !split_visible {
            content = content.flex_col().child(self.render_dock_main(w, theme, cx, dragging));
        } else {
            let horizontal = layout.horizontal;
            let splitter_dragging = self.dock_split.as_ref().is_some_and(|d| d.dock == DockId::Panel);
            let splitter_min = if splitter_dragging {
                0.
            } else if horizontal {
                dock::MIN_HORIZONTAL
            } else {
                dock::MIN_VERTICAL
            };
            let (main_weight, pane_weight) = if let Some(current) = panel_override {
                let usable = layout.usable.max(1.);
                let current = current.clamp(0., usable);
                if layout.pane_first { (usable - current, current) } else { (current, usable - current) }
            } else if horizontal {
                let main = panel_state.horizontal_ratio;
                (main, 1. - main)
            } else {
                let main = panel_state.vertical_ratio;
                (main, 1. - main)
            };
            let main_slot = self.render_pdf_slot(
                DockId::Pdf,
                dragging == Some(DockId::Pdf),
                main_weight as f32,
                splitter_min as f32,
                horizontal,
                w,
                theme,
                cx,
            );
            let pane = self.render_dock_pane(
                DockId::Panel,
                dragging == Some(DockId::Panel),
                pane_weight as f32,
                splitter_min as f32,
                horizontal,
                w,
                theme,
                cx,
            );
            let splitter = self.render_dock_splitter(DockId::Panel, horizontal, theme, cx);
            content = if horizontal { content.flex_row() } else { content.flex_col() };
            content = if layout.pane_first {
                content.child(pane).child(splitter).child(main_slot)
            } else {
                content.child(main_slot).child(splitter).child(pane)
            };
        }

        let mut scene = div().id("dock-scene").absolute().top_0().left_0().size_full().child(content);
        if let Some(drag) = &self.dock_split {
            let rects = dock::layout_rects(area, self.dock(drag.dock), Some(drag.current));
            if let Some(splitter) = rects.splitter {
                let label = if drag.horizontal {
                    format!("Width {} px", rects.main.w.round() as i32)
                } else {
                    format!("Height {} px", rects.main.h.round() as i32)
                };
                let center_x = splitter.x + splitter.w / 2.;
                let center_y = splitter.y + splitter.h / 2.;
                let left = (center_x - 52.).clamp(0., (area.x + area.w + 4. - 104.).max(0.));
                let top = (center_y - if drag.horizontal { 57. } else { 43. }).clamp(0., (area.y + area.h + 4. - 26.).max(0.));
                scene = scene.child(
                    div()
                        .absolute()
                        .left(px(left as f32))
                        .top(px(top as f32))
                        .w(px(104.))
                        .h(px(26.))
                        .rounded(theme.radius.md)
                        .bg(theme.colors.foreground)
                        .shadow(theme.shadows.md.to_vec())
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(theme.colors.background)
                        .text_size(px(11.))
                        .child(label),
                );
            }
        }
        if let Some(drag) = &self.dock_drag {
            if drag.active {
                let host = self.dock(DockId::Panel);
                if let Some(side) = drag.preview {
                    let preview = dock::preview_rect(area, host, side, drag.dock == DockId::Pdf);
                    scene = scene.child(
                        div()
                            .absolute()
                            .left(px(preview.x as f32))
                            .top(px(preview.y as f32))
                            .w(px(preview.w as f32))
                            .h(px(preview.h as f32))
                            .rounded(theme.radius.lg)
                            .bg(theme.colors.primary.opacity(0.14))
                            .border_1()
                            .border_color(theme.colors.primary),
                    );
                }
                for side in DockSide::ALL {
                    scene = scene.child(self.render_indicator(dock::indicator_rect(area, side), side, drag.preview == Some(side), theme));
                }
                let (x, y) = drag.pointer;
                scene = scene.child(
                    div()
                        .absolute()
                        .left(px((x + 12.) as f32))
                        .top(px((y + 12.) as f32))
                        .h(px(40.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .px(px(14.))
                        .bg(theme.colors.primary)
                        .rounded(theme.radius.md)
                        .shadow(theme.shadows.lg.to_vec())
                        .child(icon_svg(LucideIcon::Move, 14., theme.colors.primary_foreground))
                        .child(
                            div()
                                .max_w(px(220.))
                                .truncate()
                                .text_size(px(13.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.colors.primary_foreground)
                                .child(drag.dock.title()),
                        ),
                );
            }
        }
        scene
    }

    fn render_dock_main(&self, w: &mut Window, theme: &UiTheme, cx: &mut Context<Self>, dragging: Option<DockId>) -> impl IntoElement + use<> {
        let mut main = div().size_full().flex().flex_col();
        if self.dock(DockId::Pdf).layout != DockLayout::Floating {
            main = main.child(self.render_dock_pane(DockId::Pdf, dragging == Some(DockId::Pdf), 1., 0., true, w, theme, cx));
        }
        main
    }

    #[allow(clippy::too_many_arguments)]
    fn render_pdf_slot(
        &self,
        dock: DockId,
        hidden: bool,
        weight: f32,
        min: f32,
        horizontal: bool,
        w: &mut Window,
        theme: &UiTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.dock(dock).layout != DockLayout::Floating {
            return self.render_dock_pane(dock, hidden, weight, min, horizontal, w, theme, cx);
        }
        let mut slot = div().flex().flex_col().flex_grow(weight.max(0.0001)).flex_shrink(1.).flex_basis(px(0.));
        slot = if horizontal { slot.h_full().min_w(px(min)) } else { slot.w_full().min_h(px(min)) };
        slot.into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_dock_pane(
        &self,
        dock: DockId,
        hidden: bool,
        weight: f32,
        min: f32,
        horizontal: bool,
        w: &mut Window,
        theme: &UiTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let header = self.dock_header(dock, false, theme, cx);
        let content = self.dock_pane_content(dock, w, theme, cx);
        let mut pane = div()
            .id(("dock-pane", dock.index()))
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(theme.colors.card)
            .border_1()
            .border_color(theme.colors.border)
            .rounded(theme.radius.lg)
            .shadow(theme.shadows.sm.to_vec())
            .flex_grow(weight.max(0.0001))
            .flex_shrink(1.)
            .flex_basis(px(0.));
        pane = if horizontal { pane.h_full().min_w(px(min)) } else { pane.w_full().min_h(px(min)) };
        pane.when(hidden, |d| d.opacity(0.))
            .child(header)
            .child(div().flex_1().min_h_0().min_w_0().flex().flex_col().overflow_hidden().child(content))
            .into_any_element()
    }

    fn dock_header(&self, dock: DockId, floating: bool, theme: &UiTheme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let leading = match dock {
            DockId::Panel => LucideIcon::Table,
            DockId::Pdf => LucideIcon::FileText,
        };
        let float_icon = if floating { LucideIcon::ArrowDownLeft } else { LucideIcon::ArrowUpRight };
        let float_label = if floating { "停靠回主窗口" } else { "弹出为浮动窗口" };
        div()
            .id(("dock-header", dock.index()))
            .flex_none()
            .h(px(40.))
            .px_3()
            .flex()
            .items_center()
            .gap(px(8.))
            .bg(theme.colors.card)
            .border_b_1()
            .border_color(theme.colors.border)
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, e, window, cx| this.dock_header_down(dock, floating, e, window, cx)))
            .child(icon_svg(leading, 14., theme.colors.muted_foreground))
            .child(div().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).text_color(theme.colors.card_foreground).child(dock.title()))
            .child(div().flex_1())
            .child(icon_svg(LucideIcon::GripVertical, 14., theme.colors.muted_foreground.opacity(0.6)))
            .child(
                div()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        Button::new(("dock-float", dock.index()))
                            .variant(ButtonVariant::Ghost)
                            .size(ButtonSize::IconXs)
                            .aria_label(float_label)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.toggle_dock_floating(dock, window, cx);
                            }))
                            .child(icon_svg(float_icon, 14., theme.colors.muted_foreground)),
                    ),
            )
    }

    fn dock_pane_content(&self, dock: DockId, w: &mut Window, theme: &UiTheme, cx: &mut Context<Self>) -> AnyElement {
        match dock {
            DockId::Panel => div()
                .size_full()
                .flex()
                .flex_col()
                .min_h_0()
                .min_w_0()
                .child(self.grid.clone())
                .into_any_element(),
            DockId::Pdf => div()
                .size_full()
                .flex()
                .flex_col()
                .min_h_0()
                .min_w_0()
                .child(self.preview(w, theme, cx))
                .into_any_element(),
        }
    }

    fn render_dock_splitter(&self, dock: DockId, horizontal: bool, theme: &UiTheme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let dragging = self.dock_split.as_ref().is_some_and(|d| d.dock == dock);
        let hovered = self.split_hover[dock.index()];
        let line_color = if dragging {
            theme.colors.primary
        } else if hovered {
            theme.colors.primary.opacity(0.45)
        } else {
            theme.colors.border
        };
        let handle_color = if dragging {
            theme.colors.primary
        } else {
            theme.colors.muted_foreground.opacity(0.5)
        };
        let size = dock::SPLITTER as f32;
        let mut splitter = div()
            .id(("dock-splitter", dock.index()))
            .relative()
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .cursor(if horizontal { CursorStyle::ResizeColumn } else { CursorStyle::ResizeRow })
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, e, window, cx| this.dock_splitter_down(dock, e, window, cx)))
            .on_hover(cx.listener(move |this, hovered: &bool, _window, cx| {
                if this.split_hover[dock.index()] != *hovered {
                    this.split_hover[dock.index()] = *hovered;
                    cx.notify();
                }
            }));
        splitter = if horizontal {
            splitter.w(px(size)).h_full()
        } else {
            splitter.h(px(size)).w_full()
        };
        if horizontal {
            splitter = splitter.child(div().absolute().top_0().left(px(3.5)).w(px(1.)).h_full().bg(line_color));
        } else {
            splitter = splitter.child(div().absolute().left_0().top(px(3.5)).h(px(1.)).w_full().bg(line_color));
        }
        if hovered || dragging {
            let dot_color = theme.colors.primary_foreground;
            let dots = move || (0..3).map(move |_| div().w(px(2.)).h(px(2.)).rounded(px(1.)).bg(dot_color));
            let handle = if horizontal {
                div()
                    .w(px(6.))
                    .h(px(36.))
                    .rounded(px(3.))
                    .bg(handle_color)
                    .when(dragging, |d| d.flex().flex_col().items_center().justify_center().gap(px(3.)).children(dots()))
            } else {
                div()
                    .w(px(36.))
                    .h(px(6.))
                    .rounded(px(3.))
                    .bg(handle_color)
                    .when(dragging, |d| d.flex().flex_row().items_center().justify_center().gap(px(3.)).children(dots()))
            };
            splitter = splitter.child(handle);
        }
        splitter
    }

    fn render_indicator(&self, rect: dock::Rect, side: DockSide, hot: bool, theme: &UiTheme) -> impl IntoElement + use<> {
        let bg = if hot { theme.colors.accent } else { theme.colors.popover };
        let border = if hot { theme.colors.primary } else { theme.colors.border };
        let bar_color = if hot { theme.colors.primary } else { theme.colors.muted_foreground.opacity(0.4) };
        let arrow_color = if hot { theme.colors.primary } else { theme.colors.foreground };
        let bar = |vertical: bool| {
            if vertical {
                div().w(px(5.)).h(px(24.)).rounded(px(3.)).bg(bar_color)
            } else {
                div().w(px(24.)).h(px(5.)).rounded(px(3.)).bg(bar_color)
            }
        };
        let icon = match side {
            DockSide::Top => div().flex().flex_col().items_center().gap(px(2.)).child(bar(false)).child(icon_svg(LucideIcon::ArrowUp, 13., arrow_color)),
            DockSide::Bottom => div().flex().flex_col().items_center().gap(px(2.)).child(icon_svg(LucideIcon::ArrowDown, 13., arrow_color)).child(bar(false)),
            DockSide::Left => div().flex().flex_row().items_center().gap(px(2.)).child(bar(true)).child(icon_svg(LucideIcon::ChevronLeft, 13., arrow_color)),
            DockSide::Right => div().flex().flex_row().items_center().gap(px(2.)).child(icon_svg(LucideIcon::ChevronRight, 13., arrow_color)).child(bar(true)),
        };
        div()
            .absolute()
            .left(px(rect.x as f32))
            .top(px(rect.y as f32))
            .w(px(rect.w as f32))
            .h(px(rect.h as f32))
            .rounded(theme.radius.lg)
            .bg(bg)
            .border_1()
            .border_color(border)
            .shadow(theme.shadows.lg.to_vec())
            .flex()
            .items_center()
            .justify_center()
            .child(icon)
    }

    fn render_floating_pane(&mut self, dock: DockId, window: &mut Window, theme: &UiTheme, cx: &mut Context<Self>) -> AnyElement {
        if dock == DockId::Pdf {
            self.sync_page_from_scroll(window, cx);
            self.ensure_render(window, cx);
        }
        let header = self.dock_header(dock, true, theme, cx);
        let content = self.dock_pane_content(dock, window, theme, cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.colors.card)
            .child(header)
            .child(div().flex_1().min_h_0().min_w_0().flex().flex_col().overflow_hidden().child(content))
            .into_any_element()
    }

    fn floating_mouse_move(&mut self, e: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.dock_drag.is_some() {
            let pointer = self.pointer_to_dock(window, e.position, true);
            self.update_header_drag(pointer, cx);
            return;
        }
        if self.drag.is_some() {
            self.update_annotation_drag(e, window, cx);
        }
    }

    fn floating_pointer_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_drag(window, cx);
        self.finish_dock_pointer(window, cx);
    }
}

struct FloatingPane {
    workspace: Entity<Workspace>,
    dock: DockId,
    _subs: Vec<Subscription>,
}

impl FloatingPane {
    fn new(workspace: Entity<Workspace>, dock: DockId, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let subs = vec![
            cx.observe_window_bounds(window, move |this, window, cx| {
                let bounds = window.window_bounds();
                let maximized = window.is_maximized();
                let dock = this.dock;
                this.workspace.update(cx, |ws, cx| ws.on_floating_bounds(dock, bounds, maximized, cx));
            }),
            cx.observe(&workspace, |_, _, cx| cx.notify()),
        ];
        Self { workspace, dock, _subs: subs }
    }
}

impl Render for FloatingPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = UiTheme::read(cx).clone();
        let dock = self.dock;
        let title_bar = TitleBar::new()
            .page(true)
            .child(app_logo(15.))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(theme.colors.muted_foreground)
                    .child(format!("aCRF · {}", dock.title())),
            );
        let content = self.workspace.update(cx, |ws, cx| ws.render_floating_pane(dock, window, &theme, cx));
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.colors.card)
            .text_color(theme.colors.card_foreground)
            .text_size(px(13.))
            .font_family(theme.fonts.body.clone())
            .on_mouse_move(cx.listener(move |this, e, window, cx| {
                this.workspace.update(cx, |ws, cx| ws.floating_mouse_move(e, window, cx));
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(move |this, _, window, cx| {
                this.workspace.update(cx, |ws, cx| ws.floating_pointer_up(window, cx));
            }))
            .on_mouse_up_out(MouseButton::Left, cx.listener(move |this, _, window, cx| {
                this.workspace.update(cx, |ws, cx| ws.floating_pointer_up(window, cx));
            }))
            .child(title_bar)
            .child(div().flex_1().min_h_0().min_w_0().flex().flex_col().overflow_hidden().child(content))
    }
}
