use std::{
    cell::{Cell, RefCell}, collections::{HashMap, HashSet, VecDeque}, path::{Path, PathBuf}, rc::Rc,
    sync::{Arc, Mutex},
};

use gpui_icons::{LucideIcon, lucide};
use gpui_kit::{prelude::*, *};
use gpuicn::{
    alert_dialog::{alert_dialog_action, alert_dialog_cancel, alert_dialog_with},
    badge::{Badge, BadgeVariant},
    button::{Button, ButtonSize, ButtonVariant},
    dialog::{DialogHandle, dialog_close, dialog_description, dialog_footer, dialog_header, dialog_popup, dialog_title, dialog_with},
    empty::{Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyMediaVariant, EmptyTitle},
    input::{Input, InputEvent, InputState},
    scroll_area::scroll_area_scrollbar_for,
    select::{Select, SelectEvent, SelectItem, SelectState},
    separator::Separator,
    theme::{Appearance, ThemeMode, UiTheme},
    title_bar::{TitleBar, title_bar_options, title_bar_window_options},
    toggle::{Toggle, ToggleSize, ToggleVariant},
};
use rfd::AsyncFileDialog;

use crate::{datagrid::{self, GridEvent, GridView}, dock::{self, DockLayout, DockSide, DockState}, engine::{Engine, Opened, project::{LoadedProject, PROJECT_DB_FILENAME, ProjectStore, ProjectSummary, db_file_size, default_project_data_dir, format_bytes, is_custom_data_dir, same_dir}}, model::{
    self, Annotation, BASE_SCALE, Border, Coord, Horizontal, Page, Row, Vertical,
}};

const DATABASES: [&str; 5] = ["Rave", "VieDoc", "AuroraPrime", "Taimei", "Clinflash"];
const GUTTER: f32 = 20.;
const PAGE_GAP: f32 = 16.;

#[derive(Clone, Copy, Debug)]
struct PageSlot {
    top: f32,
    width: f32,
    height: f32,
}

fn page_layout(pages: &[Page], zoom: f64) -> (Vec<PageSlot>, f32, f32) {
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

fn visible_page_range(slots: &[PageSlot], view_top: f32, view_bottom: f32, margin: f32, fallback: usize) -> std::ops::Range<usize> {
    if slots.is_empty() {
        return 0..0;
    }
    if view_bottom <= view_top + 1.0 {
        let start = fallback.min(slots.len() - 1);
        return start..(start + 2).min(slots.len());
    }
    let min_y = view_top - margin;
    let max_y = view_bottom + margin;
    let mut first = None;
    let mut last = None;
    for (i, slot) in slots.iter().enumerate() {
        if slot.top + slot.height >= min_y && slot.top <= max_y {
            first.get_or_insert(i);
            last = Some(i);
        }
    }
    match (first, last) {
        (Some(f), Some(l)) => f..(l + 1),
        _ if view_bottom < slots[0].top => 0..1,
        _ => (slots.len() - 1)..slots.len(),
    }
}

fn dominant_page(slots: &[PageSlot], view_top: f32, view_bottom: f32, fallback: usize) -> usize {
    if slots.is_empty() {
        return 0;
    }
    if view_bottom <= view_top + 1.0 {
        return fallback.min(slots.len() - 1);
    }
    let mut best: Option<(usize, f32)> = None;
    for (i, slot) in slots.iter().enumerate() {
        let overlap = (slot.top + slot.height).min(view_bottom) - slot.top.max(view_top);
        if overlap > 0.0 && best.is_none_or(|(_, b)| overlap > b) {
            best = Some((i, overlap));
        }
    }
    if let Some((idx, _)) = best {
        return idx;
    }
    let center = (view_top + view_bottom) * 0.5;
    slots
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| {
            let da = ((a.top + a.height * 0.5) - center).abs();
            let db = ((b.top + b.height * 0.5) - center).abs();
            da.total_cmp(&db)
        })
        .map_or(0, |(i, _)| i)
}

fn anchored_scroll_offset(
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

#[derive(Default)]
struct Worker {
    engine: Option<Engine>,
}

impl Worker {
    fn run<T>(&mut self, f: impl FnOnce(&mut Engine) -> Result<T, String>) -> Result<T, String> {
        if self.engine.as_ref().is_none_or(Engine::is_faulted) {
            self.engine = Some(Engine::start()?);
        }
        let engine = self.engine.as_mut().unwrap();
        f(engine)
    }

    fn open_path(&mut self, path: &Path) -> Result<(Opened, Vec<u8>), String> {
        let bytes = std::fs::read(path)
            .map_err(|e| format!("无法读取 PDF 文件 {}：{e}", path.display()))?;
        let opened = self.run(|engine| engine.open_bytes(bytes.clone(), Some(path.to_path_buf())))?;
        Ok((opened, bytes))
    }

    fn open_bytes(&mut self, bytes: Vec<u8>) -> Result<Opened, String> {
        self.run(|engine| engine.open_bytes(bytes, None))
    }

    fn clear(&mut self) {
        if let Some(engine) = self.engine.as_mut() {
            engine.clear();
        }
    }

    fn snapshot_bytes(&self) -> Option<Vec<u8>> {
        self.engine.as_ref().and_then(Engine::snapshot_bytes)
    }
}

type SharedWorker = Arc<Mutex<Worker>>;

fn work<T: Send + 'static>(worker: SharedWorker, cx: &App, f: impl FnOnce(&mut Worker) -> Result<T, String> + Send + 'static) -> Task<Result<T, String>> {
    cx.background_executor().spawn(async move {
        let mut guard = worker.lock().map_err(|_| "无法访问文档引擎。".to_owned())?;
        f(&mut guard)
    })
}

#[derive(Clone, Default)]
struct Content {
    rows: Vec<Row>,
    annotations: HashMap<String, Annotation>,
    revision: u64,
    by_form: bool,
    chinese: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
struct RenderKey {
    document: u64,
    page: usize,
    scale: u32,
}

struct Drag {
    id: String,
    start: Coord,
    original: Annotation,
    candidate: Annotation,
    kind: DragKind,
}

#[derive(Clone, Copy)]
enum DragKind { Box, Callout }

#[derive(Clone, Copy)]
struct ScrubDrag {
    axis: usize,
    press_x: f32,
    last_x: f32,
    start: i32,
    raw: f64,
    active: bool,
    value: i32,
}

#[derive(Clone, Copy)]
enum FileAction { Open, Import, Export, Save(bool) }

/// The two docks of the workspace, mirroring Avalonia's `PanelDock` / `PdfDock`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DockId { Panel, Pdf }

impl DockId {
    const ALL: [DockId; 2] = [DockId::Panel, DockId::Pdf];

    fn index(self) -> usize {
        match self { DockId::Panel => 0, DockId::Pdf => 1 }
    }

    fn title(self) -> &'static str {
        match self { DockId::Panel => "注释信息", DockId::Pdf => "PDF 预览" }
    }
}

struct SplitDrag {
    dock: DockId,
    horizontal: bool,
    /// Cursor coordinate (dock-area-local) when the drag started.
    origin: f64,
    /// First column/row size when the drag started.
    initial: f64,
    /// Area size available to both columns/rows (splitter excluded).
    total: f64,
    current: f64,
    min: f64,
}

struct HeaderDrag {
    dock: DockId,
    from_floating: bool,
    press: (f64, f64),
    pointer: (f64, f64),
    active: bool,
    preview: Option<DockSide>,
}

struct FloatingWindow {
    dock: DockId,
    window: AnyWindowHandle,
}

struct ConfirmPrompt {
    title: SharedString,
    detail: SharedString,
    confirm_label: SharedString,
    destructive: bool,
    on_confirm: Option<Box<dyn FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>)>>,
    secondary_label: Option<SharedString>,
    secondary_destructive: bool,
    on_secondary: Option<Box<dyn FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>)>>,
}

pub struct Workspace {
    worker: SharedWorker,
    path: Option<PathBuf>,
    pdf_name: Option<String>,
    spec_name: Option<String>,
    save_workspace_on_close: bool,
    project_store: Option<Arc<Mutex<ProjectStore>>>,
    project_db_path: Option<PathBuf>,
    projects: Vec<ProjectSummary>,
    active_project: Option<ProjectSummary>,
    project_dialog_handle: DialogHandle,
    project_name_input: Entity<InputState>,
    new_project_pdf: Option<PathBuf>,
    new_project_spec: Option<PathBuf>,
    rename_target: Option<String>,
    rename_input: Entity<InputState>,
    project_error: Option<String>,
    pages: Vec<Page>,
    document: u64,
    page: usize,
    page_input: Entity<InputState>,
    domain_offsets: [i32; 2],
    domain_inputs: [Entity<InputState>; 2],
    scrub: Option<ScrubDrag>,
    zoom: f64,
    database: usize,
    database_select: Entity<SelectState>,
    edit_pdf: bool,
    content: Content,
    undo: VecDeque<Content>,
    redo: Vec<Content>,
    sequence: u64,
    saved: u64,
    colors: HashMap<String, &'static str>,
    labels: Vec<Annotation>,
    annots_by_page: HashMap<usize, Vec<String>>,
    labels_by_page: HashMap<usize, Vec<usize>>,
    selected: Option<usize>,
    grid: Entity<GridView>,
    page_scroll: ScrollHandle,
    page_bounds: Rc<RefCell<HashMap<usize, Bounds<Pixels>>>>,
    last_scroll_y: Pixels,
    zoom_render_seq: u64,
    zoom_debouncing: bool,
    drag: Option<Drag>,
    cache: VecDeque<(RenderKey, Arc<RenderImage>, usize)>,
    loading: Option<RenderKey>,
    render_errors: HashMap<RenderKey, String>,
    busy: bool,
    suppress_select: bool,
    status: String,
    error: bool,
    docks: [DockState; 2],
    dock_area: Rc<Cell<Bounds<Pixels>>>,
    dock_split: Option<SplitDrag>,
    dock_drag: Option<HeaderDrag>,
    split_hover: [bool; 2],
    main_bounds: Bounds<Pixels>,
    floating: Vec<FloatingWindow>,
    confirm_handle: DialogHandle,
    confirm_prompt: Option<ConfirmPrompt>,
    _subs: Vec<Subscription>,
}

impl Workspace {
    pub fn new(w: &mut Window, cx: &mut Context<Self>) -> Self {
        let page_input = cx.new(|cx| InputState::new(w, cx).default_value("1"));
        cx.subscribe_in(&page_input, w, |this, field, event, w, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) && !this.busy {
                match field.read(cx).value().trim().parse::<usize>() {
                    Ok(n) if n > 0 && n <= this.pages.len() => this.set_page(n - 1, w, cx),
                    _ => this.message(format!("页码必须在 1–{} 之间。", this.pages.len()), true, cx),
                }
            }
        }).detach();
        let domain_offsets = dock::load_domain_offsets();
        let domain_inputs = std::array::from_fn(|axis| cx.new(|cx| InputState::new(w, cx).default_value(domain_offsets[axis].to_string())));
        let domain_subs: Vec<_> = domain_inputs.iter().enumerate().map(|(axis, input)| {
            cx.subscribe_in(input, w, move |this, _, event: &InputEvent, w, cx| match event {
                InputEvent::PressEnter { .. } => this.commit_domain_input(axis, true, w, cx),
                InputEvent::Blur => this.commit_domain_input(axis, false, w, cx),
                _ => {}
            })
        }).collect();
        let database_select = cx.new(|cx| {
            let mut state = SelectState::new(
                DATABASES.iter().map(|&db| SelectItem::new(db, db)),
                w,
                cx,
            );
            state.set_value(Some(DATABASES[0].into()), w, cx);
            state
        });
        let db_sub = cx.subscribe(&database_select, |this, _, event: &SelectEvent, cx| {
            if let SelectEvent::Change(Some(value)) = event {
                if let Some(index) = DATABASES.iter().position(|&db| db == value.as_ref()) {
                    this.database = index;
                    cx.notify();
                }
            }
        });
        let entity = cx.weak_entity();
        w.on_window_should_close(cx, move |w, cx| {
            entity.update(cx, |this, cx| this.confirm_close(w, cx)).unwrap_or(true)
        });
        let grid = cx.new(|cx| GridView::new(w, cx));
        cx.subscribe_in(&grid, w, |this, _, event, w, cx| this.on_grid_event(event, w, cx)).detach();
        let project_name_input = cx.new(|cx| InputState::new(w, cx).placeholder("输入项目号（例如 Study-001）"));
        let rename_input = cx.new(|cx| InputState::new(w, cx).placeholder("新项目名称"));
        let name_sub = cx.subscribe_in(&project_name_input, w, |this, _, event: &InputEvent, w, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) && !this.busy {
                this.create_and_open_project(w, cx);
            }
        });
        let rename_sub = cx.subscribe_in(&rename_input, w, |this, _, event: &InputEvent, w, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) && !this.busy {
                this.commit_rename_project(w, cx);
            }
        });
        let (project_store, project_db_path, projects, last_project_id, init_status, init_error) =
            match ProjectStore::open_default() {
                Ok(store) => {
                    let db_path = store.db_path().to_path_buf();
                    let list = store.list_projects().unwrap_or_default();
                    let last = store.get_last_project_id().ok().flatten();
                    let status = if list.is_empty() {
                        "请点击「项目管理」新建项目，或直接打开 PDF / 导入 Spec。".to_owned()
                    } else {
                        format!("已加载 {} 个本地项目。", list.len())
                    };
                    (Some(Arc::new(Mutex::new(store))), Some(db_path), list, last, status, false)
                }
                Err(err) => (None, None, Vec::new(), None, format!("项目数据库初始化失败：{err}"), true),
            };
        if let Some(last_id) = last_project_id
            && projects.iter().any(|p| p.id == last_id)
        {
            let weak = cx.weak_entity();
            w.defer(cx, move |w, cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.open_project_by_id(last_id, false, w, cx);
                });
            });
        }
        let (saved_panel, saved_pdf) = dock::load_saved();
        let mut docks = [DockState::default(), DockState::default()];
        if let Some(state) = saved_panel { docks[DockId::Panel.index()] = state; }
        if let Some(state) = saved_pdf { docks[DockId::Pdf.index()] = state; }
        let mut subs = vec![db_sub, name_sub, rename_sub];
        subs.extend(domain_subs);
        let closed_entity = cx.weak_entity();
        subs.push(cx.on_window_closed(move |cx, id| {
            let _ = closed_entity.update(cx, |this, cx| this.on_window_closed(id, cx));
        }));
        let bounds_sub = cx.observe_window_bounds(w, |this, window, _| {
            this.main_bounds = window.bounds();
        });
        subs.push(bounds_sub);
        Self {
            worker: Default::default(), path: None, pdf_name: None, spec_name: None,
            save_workspace_on_close: false,
            project_store, project_db_path, projects, active_project: None,
            project_dialog_handle: DialogHandle::new(false),
            project_name_input, new_project_pdf: None, new_project_spec: None,
            rename_target: None, rename_input, project_error: None,
            pages: vec![], document: 0, page: 0,
            page_input, domain_offsets, domain_inputs, scrub: None,
            zoom: 1., database: 0, database_select, edit_pdf: true,
            content: Content::default(), undo: VecDeque::new(), redo: vec![], sequence: 0, saved: 0,
            colors: HashMap::new(), labels: vec![],
            annots_by_page: HashMap::new(), labels_by_page: HashMap::new(),
            selected: None, grid,
            page_scroll: ScrollHandle::new(),
            page_bounds: Rc::new(RefCell::new(HashMap::new())), last_scroll_y: px(0.),
            zoom_render_seq: 0, zoom_debouncing: false, drag: None,
            cache: VecDeque::new(), loading: None, render_errors: HashMap::new(), busy: false,
            suppress_select: false, status: init_status, error: init_error,
            docks, dock_area: Rc::new(Cell::new(Bounds::default())),
            dock_split: None, dock_drag: None, split_hover: [false; 2],
            main_bounds: w.bounds(), floating: vec![],
            confirm_handle: DialogHandle::new(false), confirm_prompt: None, _subs: subs,
        }
    }

    fn message(&mut self, text: impl Into<String>, error: bool, cx: &mut Context<Self>) {
        self.status = text.into();
        self.error = error;
        cx.notify();
    }

    fn dirty(&self, _cx: &App) -> bool {
        self.content.revision != self.saved || self.drag.as_ref().is_some_and(|d| d.original != d.candidate)
    }

    fn confirm_close(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.confirm_prompt.is_some() || self.project_dialog_handle.is_open() {
            return false;
        }
        if self.busy {
            self.message("请等待当前文件操作完成。", false, cx);
            return false;
        }
        if self.active_project.is_some() {
            self.flush_pending_edits(w, cx);
            match self.save_active_project_spec_sync(None) {
                Ok(_) => {
                    self.saved = self.content.revision;
                    self.shutdown_docks(w, cx);
                    return true;
                }
                Err(err) => {
                    self.message(format!("关闭前保存到数据库失败：{err}"), true, cx);
                    self.confirm(
                        "保存到数据库失败",
                        &format!("无法将 Spec 数据写入 SQLite：{err}\n仍要直接关闭吗？"),
                        "仍要关闭",
                        true,
                        w,
                        cx,
                        |this, w, cx| {
                            this.shutdown_docks(w, cx);
                            w.remove_window();
                        },
                    );
                    return false;
                }
            }
        }
        if self.pages.is_empty() && self.content.rows.is_empty() {
            self.shutdown_docks(w, cx);
            return true;
        }
        self.flush_pending_edits(w, cx);
        self.confirm_with_secondary(
            "是否保存并新建项目？",
            "当前尚未选择项目，关闭前可将当前的 PDF 与 Spec 数据新建为项目并保存到本地数据库。",
            "保存并新建项目",
            false,
            "不保存关闭",
            true,
            w,
            cx,
            |this, w, cx| {
                this.open_project_manager_for_save_and_close(w, cx);
            },
            |this, w, cx| {
                this.shutdown_docks(w, cx);
                w.remove_window();
            },
        );
        false
    }

    fn shutdown_docks(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.save_dock_settings();
        self.close_all_floating(w, cx);
    }

    fn confirm(
        &mut self,
        title: &str,
        detail: &str,
        confirm_label: &str,
        destructive: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
        yes: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        self.busy = true;
        self.confirm_prompt = Some(ConfirmPrompt {
            title: title.to_owned().into(),
            detail: detail.to_owned().into(),
            confirm_label: confirm_label.to_owned().into(),
            destructive,
            on_confirm: Some(Box::new(yes)),
            secondary_label: None,
            secondary_destructive: false,
            on_secondary: None,
        });
        self.confirm_handle.open(w, cx);
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    fn confirm_with_secondary(
        &mut self,
        title: &str,
        detail: &str,
        confirm_label: &str,
        destructive: bool,
        secondary_label: &str,
        secondary_destructive: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
        yes: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        secondary: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        self.busy = true;
        self.confirm_prompt = Some(ConfirmPrompt {
            title: title.to_owned().into(),
            detail: detail.to_owned().into(),
            confirm_label: confirm_label.to_owned().into(),
            destructive,
            on_confirm: Some(Box::new(yes)),
            secondary_label: Some(secondary_label.to_owned().into()),
            secondary_destructive,
            on_secondary: Some(Box::new(secondary)),
        });
        self.confirm_handle.open(w, cx);
        cx.notify();
    }

    fn restyle(&mut self) {
        (self.colors, self.labels) = model::domain_styles(&self.content.rows, &self.pages, self.content.by_form, self.content.chinese, self.domain_offsets);
        self.annots_by_page.clear();
        for row in &self.content.rows {
            if let Some(a) = self.content.annotations.get(&row.annotation_unique_id) {
                self.annots_by_page.entry(a.page_index).or_default().push(a.id.clone());
            }
        }
        self.labels_by_page.clear();
        for (idx, label) in self.labels.iter().enumerate() {
            self.labels_by_page.entry(label.page_index).or_default().push(idx);
        }
    }

    fn hydrate(&mut self) {
        self.content.annotations = self.content.rows.iter().filter_map(|r| r.to_annotation(self.pages.len(), self.content.chinese))
            .map(|a| (a.id.clone(), a)).collect();
        self.restyle();
    }

    fn record(&mut self) {
        if self.undo.len() == 20 { self.undo.pop_front(); }
        self.undo.push_back(self.content.clone());
        self.redo.clear();
        self.advance_revision();
    }

    fn advance_revision(&mut self) {
        self.sequence += 1;
        self.content.revision = self.sequence;
    }

    fn history(&mut self, redo: bool, w: &mut Window, cx: &mut Context<Self>) {
        let prior = if redo { self.redo.pop() } else { self.undo.pop_back() };
        if let Some(prior) = prior {
            let selected_id = self.selected.and_then(|i| self.content.rows.get(i)).map(|r| r.annotation_unique_id.clone());
            let current = std::mem::replace(&mut self.content, prior);
            if redo { self.undo.push_back(current); } else { self.redo.push(current); }
            self.restyle();
            self.push_grid_rows(w, cx);
            let target = selected_id.and_then(|id| self.content.rows.iter().position(|r| r.annotation_unique_id == id))
                .or_else(|| self.selected.filter(|&i| i < self.content.rows.len()));
            self.set_selected(target, w, cx);
            if let Some(index) = target { self.locate(index, w, cx); }
            self.message(if redo { "已重做。" } else { "已撤销。" }, false, cx);
        }
    }

    fn set_selected(&mut self, index: Option<usize>, w: &mut Window, cx: &mut Context<Self>) {
        self.selected = index;
        self.push_grid_select(index, w, cx);
        cx.notify();
    }

    fn select(&mut self, index: usize, locate: bool, w: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.busy || index >= self.content.rows.len() { return false; }
        if self.selected != Some(index) {
            self.set_selected(Some(index), w, cx);
        }
        if locate { self.locate(index, w, cx); }
        true
    }

    fn locate(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        let row = &self.content.rows[index];
        let page_index = row.page_num.saturating_sub(1) as usize;
        if row.page_num < 1 || page_index >= self.pages.len() { return; }
        let page = &self.pages[page_index];
        let at = if let Some(a) = self.content.annotations.get(&row.annotation_unique_id) {
            let ([x,y],[width,height]) = page.display_box(a);
            [x + width/2., y + height/2.]
        } else { page.to_display([row.x.into(), row.y.into()]) };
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

    fn new_row(&mut self, at: Option<(usize, Coord)>, w: &mut Window, cx: &mut Context<Self>) {
        let target_page = at.map_or(self.page, |(p, _)| p);
        let page = self.pages.get(target_page);
        let template = if let Some(page) = page {
            let at = at.map(|(_, c)| c).unwrap_or([page.width * 0.25, page.height * 0.25]);
            let [x,y] = page.to_pdf(at);
            let text = "[NOT SUBMITTED]";
            let width = model::text_width(text, 12., self.content.chinese, false);
            let height = model::annotation_height(1, self.content.chinese);
            let [pdf_x, pdf_y] = page.to_pdf([at[0] + if page.right[0] == page.origin[0] { height } else { width },
                at[1] + if page.right[0] == page.origin[0] { width } else { height }]);
            let mut a = Annotation { pdf_x: x.min(pdf_x), pdf_y: y.min(pdf_y), page_index: target_page,
                width, height, text: text.into(),
                font_family: model::family(self.content.chinese).into(), ..Annotation::default() };
            page.clamp(&mut a);
            Some(a)
        } else { None };
        self.record();
        let mut row = Row { page_num: (target_page + 1) as i32, ..Row::default() };
        if let Some(a) = template {
            row.update_from(&a);
            row.width = 0;
            self.content.annotations.insert(a.id.clone(), a);
        }
        let i = self.content.rows.len();
        self.content.rows.push(row);
        self.restyle();
        self.push_grid_rows(w, cx);
        self.select(i, false, w, cx);
        if at.is_none() { self.locate(i, w, cx); }
        self.message("已新建注释，可在表格中直接编辑。", false, cx);
    }

    fn delete(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(i) = self.selected else { return; };
        self.record();
        let row = self.content.rows.remove(i);
        self.content.annotations.remove(&row.annotation_unique_id);
        self.restyle();
        self.push_grid_rows(w, cx);
        let next = if self.content.rows.is_empty() { None } else { Some(i.min(self.content.rows.len() - 1)) };
        self.set_selected(next, w, cx);
        self.message("已删除所选行，可撤销。", false, cx);
    }

    fn replace_rows(&mut self, mut rows: Vec<Row>, w: &mut Window, cx: &mut Context<Self>) {
        if self.content.chinese || rows.iter().any(|r| !r.annotation_text.is_ascii()) {
            crate::engine::resources::ensure_unicode_font_registered(cx);
        }
        model::normalize_rows(&mut rows);
        self.record();
        self.content.rows = rows;
        self.push_grid_reset(w, cx);
        self.hydrate();
        self.set_selected(None, w, cx);
        if !self.content.rows.is_empty() { self.select(0, true, w, cx); }
    }

    fn flush_pending_edits(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(rows) = self.grid.update(cx, |g, cx| g.flush_edit(w, cx)) {
            self.sync_rows_from_grid(rows, w, cx);
            self.advance_revision();
        }
        if let Some(drag) = self.drag.take()
            && drag.original != drag.candidate
        {
            if let Some(row) = self
                .content
                .rows
                .iter_mut()
                .find(|r| r.annotation_unique_id == drag.id)
            {
                row.update_from(&drag.candidate);
            }
            self.content.annotations.insert(drag.id, drag.candidate);
            self.advance_revision();
        }
    }

    fn refresh_project_list(&mut self) {
        if let Some(store) = self.project_store.as_ref()
            && let Ok(guard) = store.lock()
            && let Ok(list) = guard.list_projects()
        {
            self.projects = list;
        }
    }

    fn save_active_project_spec_sync(&mut self, spec_name: Option<&str>) -> Result<Option<ProjectSummary>, String> {
        let Some(active) = self.active_project.as_ref() else {
            return Ok(None);
        };
        let Some(store) = self.project_store.as_ref() else {
            return Err("项目数据库未初始化。".into());
        };
        let id = active.id.clone();
        let summary = {
            let mut guard = store.lock().map_err(|_| "无法访问项目数据库。".to_owned())?;
            guard.update_project_spec(
                &id,
                spec_name,
                &self.content.rows,
                self.database,
                self.content.by_form,
                self.content.chinese,
            )?
        };
        self.active_project = Some(summary.clone());
        self.refresh_project_list();
        Ok(Some(summary))
    }

    fn save_active_project_manual(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.active_project.is_none() {
            return;
        }
        self.flush_pending_edits(w, cx);
        match self.save_active_project_spec_sync(None) {
            Ok(Some(summary)) => {
                self.saved = self.content.revision;
                self.message(
                    format!("已同步项目「{}」到数据库（{} 行 Spec）。", summary.name, summary.row_count),
                    false,
                    cx,
                );
            }
            Ok(None) => {}
            Err(err) => self.message(format!("保存项目失败：{err}"), true, cx),
        }
    }

    fn open_project_manager(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.save_workspace_on_close = false;
        self.project_error = None;
        self.rename_target = None;
        self.refresh_project_list();
        self.project_dialog_handle.open(w, cx);
        cx.notify();
    }

    fn open_project_manager_for_save_and_close(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.save_workspace_on_close = true;
        self.project_error = None;
        self.rename_target = None;
        self.refresh_project_list();
        self.project_dialog_handle.open(w, cx);
        let input = self.project_name_input.clone();
        w.defer(cx, move |w, cx| {
            input.update(cx, |s, cx| s.focus(w, cx));
        });
        cx.notify();
    }

    fn pick_new_project_file(&mut self, is_pdf: bool, w: &mut Window, cx: &mut Context<Self>) {
        let mut picker = AsyncFileDialog::new().set_parent(w);
        if let Some(dir) = self
            .new_project_pdf
            .as_deref()
            .or(self.new_project_spec.as_deref())
            .or(self.path.as_deref())
            .and_then(Path::parent)
        {
            picker = picker.set_directory(dir);
        }
        cx.spawn_in(w, async move |view, cx| {
            let file = if is_pdf {
                picker
                    .set_title("选择项目 PDF")
                    .add_filter("PDF", &["pdf"])
                    .pick_file()
                    .await
            } else {
                picker
                    .set_title("选择项目 Spec")
                    .add_filter("Excel Spec", &["xlsx"])
                    .pick_file()
                    .await
            };
            let _ = view.update_in(cx, move |this, w, cx| {
                if let Some(file) = file {
                    let chosen = file.path().to_owned();
                    if is_pdf {
                        if this.project_name_input.read(cx).value().trim().is_empty()
                            && let Some(stem) = chosen.file_stem().and_then(|s| s.to_str())
                        {
                            let name = stem.to_owned();
                            this.project_name_input.update(cx, |s, cx| s.set_value(name, w, cx));
                        }
                        this.new_project_pdf = Some(chosen);
                    } else {
                        this.new_project_spec = Some(chosen);
                    }
                    this.project_error = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn apply_loaded_project(&mut self, loaded: LoadedProject, opened: Option<Opened>, w: &mut Window, cx: &mut Context<Self>) {
        let summary = loaded.summary;
        self.active_project = Some(summary.clone());
        self.path = None;
        self.pdf_name = summary.pdf_name.clone();
        self.spec_name = summary.spec_name.clone();
        self.save_workspace_on_close = false;
        self.pages = opened.map_or_else(Vec::new, |o| o.pages);
        self.document += 1;
        self.drag = None;
        self.zoom = 1.;
        self.undo.clear();
        self.redo.clear();
        for (_, image, _) in self.cache.drain(..) {
            cx.drop_image(image, Some(w));
        }
        self.render_errors.clear();
        self.page_bounds.borrow_mut().clear();
        self.last_scroll_y = px(0.);

        let db_idx = summary.database_index.min(DATABASES.len() - 1);
        self.database = db_idx;
        let db_name = DATABASES[db_idx];
        self.database_select.update(cx, |s, cx| {
            s.set_value(Some(db_name.into()), w, cx);
        });

        let mut rows = loaded.rows;
        model::normalize_rows(&mut rows);
        if summary.chinese || rows.iter().any(|r| !r.annotation_text.is_ascii()) {
            crate::engine::resources::ensure_unicode_font_registered(cx);
        }
        self.content = Content {
            rows,
            annotations: HashMap::new(),
            revision: self.sequence,
            by_form: summary.by_form,
            chinese: summary.chinese,
        };
        self.hydrate();
        self.saved = self.content.revision;
        self.push_grid_reset(w, cx);
        self.set_selected(None, w, cx);
        if !self.pages.is_empty() {
            self.set_page(0, w, cx);
        } else {
            self.page = 0;
            self.page_input.update(cx, |s, cx| s.set_value("1", w, cx));
        }
        if !self.content.rows.is_empty() {
            self.select(0, false, w, cx);
        }
        self.page_scroll.set_offset(point(px(0.), px(0.)));
        w.set_window_title(&format!("aCRF · {}", summary.name));
        let pdf_desc = self.pdf_name.as_deref().map_or_else(
            || "未绑定 PDF".to_owned(),
            |n| format!("{n} ({} 页)", self.pages.len()),
        );
        self.message(
            format!("已打开项目「{}」· {} · {} 行 Spec", summary.name, pdf_desc, self.content.rows.len()),
            false,
            cx,
        );
        self.ensure_render(w, cx);
    }

    fn open_project_by_id(&mut self, id: String, check_standalone_dirty: bool, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if self.active_project.is_none() && check_standalone_dirty && self.dirty(cx) {
            self.confirm(
                "切换项目？",
                "当前未绑定项目的修改将丢失。",
                "切换",
                true,
                w,
                cx,
                move |this, w, cx| this.open_project_by_id(id, false, w, cx),
            );
            return;
        }
        let Some(store) = self.project_store.clone() else {
            self.message("项目数据库未初始化。", true, cx);
            return;
        };
        self.flush_pending_edits(w, cx);
        if self.active_project.is_some()
            && let Err(err) = self.save_active_project_spec_sync(None)
        {
            self.project_error = Some(format!("保存当前项目失败：{err}"));
            self.message(format!("保存当前项目失败：{err}"), true, cx);
            return;
        }
        let worker = self.worker.clone();
        self.busy = true;
        self.project_error = None;
        self.message("正在从数据库加载项目…", false, cx);
        let task = cx.background_executor().spawn(async move {
            let loaded = {
                let guard = store.lock().map_err(|_| "无法访问项目数据库。".to_owned())?;
                let loaded = guard.load_project(&id)?;
                guard.set_last_project_id(Some(&id))?;
                loaded
            };
            let opened = if let Some(bytes) = loaded.pdf_data.clone() {
                let mut w_guard = worker.lock().map_err(|_| "无法访问文档引擎。".to_owned())?;
                Some(w_guard.open_bytes(bytes)?)
            } else {
                let mut w_guard = worker.lock().map_err(|_| "无法访问文档引擎。".to_owned())?;
                w_guard.clear();
                None
            };
            Ok::<_, String>((loaded, opened))
        });
        cx.spawn_in(w, async move |view, cx| {
            let result = task.await;
            let _ = view.update_in(cx, move |this, w, cx| {
                this.busy = false;
                match result {
                    Ok((loaded, opened)) => {
                        this.apply_loaded_project(loaded, opened, w, cx);
                        this.refresh_project_list();
                        this.project_dialog_handle.close(w, cx);
                    }
                    Err(err) => {
                        this.project_error = Some(err.clone());
                        this.message(format!("加载项目失败：{err}"), true, cx);
                    }
                }
            });
        })
        .detach();
    }

    fn create_and_open_project(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if self.save_workspace_on_close {
            self.save_current_workspace_as_new_project_and_close(w, cx);
            return;
        }
        let name = self.project_name_input.read(cx).value().trim().to_owned();
        if name.is_empty() {
            self.project_error = Some("请输入项目号。".into());
            cx.notify();
            return;
        }
        let Some(store) = self.project_store.clone() else {
            self.project_error = Some("项目数据库未初始化。".into());
            cx.notify();
            return;
        };
        self.flush_pending_edits(w, cx);
        if self.active_project.is_some()
            && let Err(err) = self.save_active_project_spec_sync(None)
        {
            self.project_error = Some(format!("保存当前项目失败：{err}"));
            cx.notify();
            return;
        }
        let pdf_path = self.new_project_pdf.clone();
        let spec_path = self.new_project_spec.clone();
        let database_index = self.database;
        let by_form = self.content.by_form;
        let chinese = self.content.chinese;
        let worker = self.worker.clone();
        self.busy = true;
        self.project_error = None;
        self.message(format!("正在创建项目「{name}」…"), false, cx);

        let task = cx.background_executor().spawn(async move {
            let (pdf_tuple, opened) = if let Some(path) = pdf_path {
                let bytes = std::fs::read(&path)
                    .map_err(|e| format!("无法读取 PDF 文件 {}：{e}", path.display()))?;
                let pdf_name = filename(&path);
                let opened = {
                    let mut w_guard = worker.lock().map_err(|_| "无法访问文档引擎。".to_owned())?;
                    w_guard.open_bytes(bytes.clone())?
                };
                (Some((pdf_name, bytes)), Some(opened))
            } else {
                let mut w_guard = worker.lock().map_err(|_| "无法访问文档引擎。".to_owned())?;
                w_guard.clear();
                (None, None)
            };

            let spec_tuple = if let Some(path) = spec_path {
                let rows = crate::engine::excel::import(&path)?;
                Some((filename(&path), rows))
            } else if let Some(ref op) = opened
                && !op.annotations.is_empty()
            {
                let mut rows = Vec::with_capacity(op.annotations.len());
                for mut a in op.annotations.clone() {
                    model::normalize_loaded_font(&mut a, chinese);
                    let mut row = Row::default();
                    row.update_from(&a);
                    rows.push(row);
                }
                let pdf_label = pdf_tuple
                    .as_ref()
                    .map(|(n, _)| format!("{n}（注释）"))
                    .unwrap_or_else(|| "PDF 注释".into());
                Some((pdf_label, rows))
            } else {
                None
            };

            let (summary, rows) = {
                let mut s_guard = store.lock().map_err(|_| "无法访问项目数据库。".to_owned())?;
                let rows_copy = spec_tuple.as_ref().map(|(_, r)| r.clone()).unwrap_or_default();
                let summary = s_guard.create_project(
                    &name,
                    pdf_tuple,
                    spec_tuple,
                    database_index,
                    by_form,
                    chinese,
                )?;
                s_guard.set_last_project_id(Some(&summary.id))?;
                (summary, rows_copy)
            };
            Ok::<_, String>((LoadedProject { summary, pdf_data: None, rows }, opened))
        });

        cx.spawn_in(w, async move |view, cx| {
            let result = task.await;
            let _ = view.update_in(cx, move |this, w, cx| {
                this.busy = false;
                match result {
                    Ok((loaded, opened)) => {
                        this.project_name_input.update(cx, |s, cx| s.set_value("", w, cx));
                        this.new_project_pdf = None;
                        this.new_project_spec = None;
                        this.project_error = None;
                        this.apply_loaded_project(loaded, opened, w, cx);
                        this.refresh_project_list();
                        this.project_dialog_handle.close(w, cx);
                    }
                    Err(err) => {
                        this.project_error = Some(err.clone());
                        this.message(format!("创建项目失败：{err}"), true, cx);
                    }
                }
            });
        })
        .detach();
    }

    fn start_rename_project(&mut self, id: String, current_name: String, w: &mut Window, cx: &mut Context<Self>) {
        self.rename_target = Some(id);
        self.project_error = None;
        let rename_input = self.rename_input.clone();
        rename_input.update(cx, |s, cx| {
            s.set_value(current_name, w, cx);
            s.focus(w, cx);
        });
        cx.notify();
    }

    fn commit_rename_project(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.rename_target.clone() else {
            return;
        };
        let new_name = self.rename_input.read(cx).value().trim().to_owned();
        if new_name.is_empty() {
            self.project_error = Some("项目名称不能为空。".into());
            cx.notify();
            return;
        }
        let Some(store) = self.project_store.as_ref() else {
            return;
        };
        let result = store
            .lock()
            .map_err(|_| "无法访问项目数据库。".to_owned())
            .and_then(|mut s| s.rename_project(&id, &new_name));
        match result {
            Ok(summary) => {
                if self.active_project.as_ref().is_some_and(|p| p.id == id) {
                    self.active_project = Some(summary.clone());
                    w.set_window_title(&format!("aCRF · {}", summary.name));
                }
                self.rename_target = None;
                self.project_error = None;
                self.refresh_project_list();
                self.message(format!("已重命名项目为「{}」。", summary.name), false, cx);
            }
            Err(err) => {
                self.project_error = Some(err);
                cx.notify();
            }
        }
    }

    fn save_current_workspace_as_new_project_and_close(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let name = self.project_name_input.read(cx).value().trim().to_owned();
        if name.is_empty() {
            self.project_error = Some("请输入项目号。".into());
            cx.notify();
            return;
        }
        let Some(store) = self.project_store.clone() else {
            self.project_error = Some("项目数据库未初始化。".into());
            cx.notify();
            return;
        };
        self.flush_pending_edits(w, cx);
        let pdf_name = self.pdf_name.clone().or_else(|| self.path.as_deref().map(filename));
        let spec_name = self.spec_name.clone();
        let rows = self.content.rows.clone();
        let database_index = self.database;
        let by_form = self.content.by_form;
        let chinese = self.content.chinese;
        let worker = self.worker.clone();
        let save_name = name.clone();
        self.busy = true;
        self.project_error = None;
        self.message(format!("正在保存项目「{name}」并关闭…"), false, cx);

        let task = cx.background_executor().spawn(async move {
            let pdf_bytes = {
                let w_guard = worker.lock().map_err(|_| "无法访问文档引擎。".to_owned())?;
                w_guard.snapshot_bytes()
            };
            let pdf_tuple = pdf_bytes.map(|bytes| {
                let label = pdf_name.unwrap_or_else(|| format!("{save_name}.pdf"));
                (label, bytes)
            });
            let spec_tuple = (!rows.is_empty()).then(|| {
                let label = spec_name.unwrap_or_else(|| format!("{save_name}_spec.xlsx"));
                (label, rows)
            });
            let mut s_guard = store.lock().map_err(|_| "无法访问项目数据库。".to_owned())?;
            let summary = s_guard.create_project(
                &save_name,
                pdf_tuple,
                spec_tuple,
                database_index,
                by_form,
                chinese,
            )?;
            s_guard.set_last_project_id(Some(&summary.id))?;
            Ok::<_, String>(summary)
        });

        cx.spawn_in(w, async move |view, cx| {
            let result = task.await;
            let _ = view.update_in(cx, move |this, w, cx| {
                this.busy = false;
                match result {
                    Ok(summary) => {
                        this.active_project = Some(summary);
                        this.saved = this.content.revision;
                        this.save_workspace_on_close = false;
                        this.project_name_input.update(cx, |s, cx| s.set_value("", w, cx));
                        this.project_error = None;
                        this.project_dialog_handle.close(w, cx);
                        this.shutdown_docks(w, cx);
                        w.remove_window();
                    }
                    Err(err) => {
                        this.project_error = Some(err.clone());
                        this.message(format!("保存项目失败：{err}"), true, cx);
                    }
                }
            });
        })
        .detach();
    }

    fn clear_workspace_state(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.active_project = None;
        self.path = None;
        self.pdf_name = None;
        self.spec_name = None;
        self.save_workspace_on_close = false;
        self.pages.clear();
        self.document += 1;
        self.drag = None;
        self.undo.clear();
        self.redo.clear();
        for (_, image, _) in self.cache.drain(..) {
            cx.drop_image(image, Some(w));
        }
        self.render_errors.clear();
        self.page_bounds.borrow_mut().clear();
        self.last_scroll_y = px(0.);
        self.content = Content {
            by_form: self.content.by_form,
            chinese: self.content.chinese,
            ..Content::default()
        };
        self.saved = self.content.revision;
        self.restyle();
        self.push_grid_reset(w, cx);
        self.set_selected(None, w, cx);
        if let Ok(mut w_guard) = self.worker.lock() {
            w_guard.clear();
        }
        w.set_window_title("aCRF · 注释工作台");
    }

    fn open_storage_dir_in_explorer(&mut self, cx: &mut Context<Self>) {
        let dir = self
            .project_db_path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .or_else(|| default_project_data_dir().ok());
        let Some(dir) = dir else {
            self.message("无法定位数据存储目录。", true, cx);
            return;
        };
        if let Err(err) = std::fs::create_dir_all(&dir) {
            self.message(format!("创建存储目录失败：{err}"), true, cx);
            return;
        }
        #[cfg(target_os = "windows")]
        let res = std::process::Command::new("explorer").arg(&dir).spawn();
        #[cfg(target_os = "macos")]
        let res = std::process::Command::new("open").arg(&dir).spawn();
        #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
        let res = std::process::Command::new("xdg-open").arg(&dir).spawn();
        if let Err(err) = res {
            self.message(format!("无法打开存储目录：{err}"), true, cx);
        }
    }

    fn pick_project_storage_dir(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let mut picker = AsyncFileDialog::new()
            .set_parent(w)
            .set_title("选择 PDF 与 Spec 数据存储位置");
        if let Some(dir) = self.project_db_path.as_deref().and_then(Path::parent) {
            picker = picker.set_directory(dir);
        }
        cx.spawn_in(w, async move |view, cx| {
            let folder = picker.pick_folder().await;
            let _ = view.update_in(cx, move |this, w, cx| {
                if let Some(folder) = folder {
                    this.request_storage_dir_change(Some(folder.path().to_owned()), w, cx);
                }
            });
        })
        .detach();
    }

    fn reset_project_storage_dir(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.request_storage_dir_change(None, w, cx);
    }

    fn request_storage_dir_change(
        &mut self,
        custom_dir: Option<PathBuf>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target_dir = match custom_dir.clone() {
            Some(dir) => dir,
            None => match default_project_data_dir() {
                Ok(dir) => dir,
                Err(err) => {
                    self.project_error = Some(err.clone());
                    self.message(err, true, cx);
                    return;
                }
            },
        };
        if let Some(cur_dir) = self.project_db_path.as_deref().and_then(Path::parent)
            && same_dir(cur_dir, &target_dir)
        {
            self.project_error = Some("当前已在使用该存储位置。".into());
            cx.notify();
            return;
        }
        let target_db = target_dir.join(PROJECT_DB_FILENAME);
        let display_dir = target_dir.to_string_lossy().into_owned();
        if target_db.exists() {
            self.confirm(
                "切换到已有数据目录？",
                &format!("目录「{display_dir}」中已存在 {PROJECT_DB_FILENAME}，确认后将直接加载该目录中的项目数据（不会覆盖原有文件）。"),
                "切换",
                false,
                w,
                cx,
                move |this, w, cx| {
                    this.apply_storage_dir_change(custom_dir, target_dir, false, w, cx);
                },
            );
        } else if !self.projects.is_empty() && self.project_store.is_some() {
            let count = self.projects.len();
            self.confirm(
                "迁移项目数据到新位置？",
                &format!("将把当前 {count} 个项目的 PDF 与 Spec 数据复制到「{display_dir}」并切换存储位置（原目录文件会保留作备份）。"),
                "迁移并切换",
                false,
                w,
                cx,
                move |this, w, cx| {
                    this.apply_storage_dir_change(custom_dir, target_dir, true, w, cx);
                },
            );
        } else {
            self.apply_storage_dir_change(custom_dir, target_dir, false, w, cx);
        }
    }

    fn apply_storage_dir_change(
        &mut self,
        custom_dir: Option<PathBuf>,
        target_dir: PathBuf,
        migrate: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.flush_pending_edits(w, cx);
        if self.active_project.is_some()
            && let Err(err) = self.save_active_project_spec_sync(None)
        {
            self.project_error = Some(format!("保存当前项目失败：{err}"));
            self.message(format!("保存当前项目失败：{err}"), true, cx);
            return;
        }
        let current_store = self.project_store.clone();
        let active_id = self.active_project.as_ref().map(|p| p.id.clone());
        let worker = self.worker.clone();
        self.busy = true;
        self.project_error = None;
        self.message(
            if migrate {
                "正在迁移项目数据库到新位置…"
            } else {
                "正在切换数据存储位置…"
            },
            false,
            cx,
        );

        let task_target_dir = target_dir.clone();
        let task = cx.background_executor().spawn(async move {
            let target_db = task_target_dir.join(PROJECT_DB_FILENAME);
            if migrate {
                let store = current_store
                    .ok_or_else(|| "当前项目数据库未初始化。".to_owned())?;
                let guard = store.lock().map_err(|_| "无法访问当前项目数据库。".to_owned())?;
                guard.copy_to(&task_target_dir)?;
            }
            let new_store = ProjectStore::open_at(&target_db)?;
            let list = new_store.list_projects()?;
            let (migrated_active, loaded_opt) = if migrate {
                let summary = active_id.and_then(|id| new_store.get_summary(&id).ok());
                (summary, None)
            } else {
                let last_id = new_store.get_last_project_id().ok().flatten();
                let target = last_id.filter(|id| list.iter().any(|p| &p.id == id));
                if let Some(id) = target {
                    let loaded = new_store.load_project(&id)?;
                    let opened = if let Some(bytes) = loaded.pdf_data.clone() {
                        let mut w_guard = worker.lock().map_err(|_| "无法访问文档引擎。".to_owned())?;
                        Some(w_guard.open_bytes(bytes)?)
                    } else {
                        let mut w_guard = worker.lock().map_err(|_| "无法访问文档引擎。".to_owned())?;
                        w_guard.clear();
                        None
                    };
                    (None, Some((loaded, opened)))
                } else {
                    let mut w_guard = worker.lock().map_err(|_| "无法访问文档引擎。".to_owned())?;
                    w_guard.clear();
                    (None, None)
                }
            };
            dock::save_project_data_dir(custom_dir.as_deref())?;
            Ok::<_, String>((new_store, target_db, list, migrated_active, loaded_opt))
        });

        cx.spawn_in(w, async move |view, cx| {
            let result = task.await;
            let _ = view.update_in(cx, move |this, w, cx| {
                this.busy = false;
                match result {
                    Ok((new_store, target_db, list, migrated_active, loaded_opt)) => {
                        this.project_store = Some(Arc::new(Mutex::new(new_store)));
                        this.project_db_path = Some(target_db.clone());
                        this.projects = list;
                        this.rename_target = None;
                        this.project_error = None;
                        if migrate {
                            if let Some(summary) = migrated_active {
                                this.active_project = Some(summary);
                            }
                            this.saved = this.content.revision;
                        } else if let Some((loaded, opened)) = loaded_opt {
                            this.apply_loaded_project(loaded, opened, w, cx);
                        } else {
                            this.clear_workspace_state(w, cx);
                        }
                        let dir_str = target_dir.to_string_lossy();
                        let count = this.projects.len();
                        this.message(
                            if migrate {
                                format!("已迁移 {count} 个项目至：{dir_str}")
                            } else {
                                format!("已切换存储位置至：{dir_str}（{count} 个项目）")
                            },
                            false,
                            cx,
                        );
                    }
                    Err(err) => {
                        this.project_error = Some(err.clone());
                        this.message(format!("更改存储位置失败：{err}"), true, cx);
                    }
                }
            });
        })
        .detach();
    }

    fn delete_project_by_id(&mut self, id: String, name: String, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.confirm(
            "删除项目？",
            &format!("将从本地 SQLite 数据库永久移除项目「{name}」及其 PDF 和 Spec 数据。"),
            "删除",
            true,
            w,
            cx,
            move |this, w, cx| {
                let Some(store) = this.project_store.as_ref() else {
                    return;
                };
                let res = store
                    .lock()
                    .map_err(|_| "无法访问项目数据库。".to_owned())
                    .and_then(|mut s| s.delete_project(&id));
                match res {
                    Ok(()) => {
                        let deleted_active = this.active_project.as_ref().is_some_and(|p| p.id == id);
                        if deleted_active {
                            this.clear_workspace_state(w, cx);
                        }
                        this.refresh_project_list();
                        this.message(format!("已删除项目「{name}」。"), false, cx);
                    }
                    Err(err) => {
                        this.project_error = Some(err.clone());
                        this.message(format!("删除项目失败：{err}"), true, cx);
                    }
                }
            },
        );
    }

    fn open(&mut self, path: PathBuf, opened: Opened, w: &mut Window, cx: &mut Context<Self>) {
        let attach = (self.path.is_none() && self.pages.is_empty()) && !self.content.rows.is_empty();
        let name = filename(&path);
        let in_project = self.active_project.is_some();
        self.path = Some(path.clone());
        self.pdf_name = Some(name.clone());
        self.pages = opened.pages;
        self.document += 1;
        self.drag = None;
        self.zoom = 1.;
        self.undo.clear();
        self.redo.clear();
        for (_, image, _) in self.cache.drain(..) { cx.drop_image(image, Some(w)); }
        self.render_errors.clear();
        self.page_bounds.borrow_mut().clear();
        self.last_scroll_y = px(0.);
        if attach || (in_project && !self.content.rows.is_empty()) {
            self.hydrate();
            self.advance_revision();
        } else {
            self.content = Content {
                by_form: self.content.by_form, chinese: self.content.chinese, ..Content::default()
            };
            for mut a in opened.annotations {
                if a.font_family == model::family(true) || !a.text.is_ascii() {
                    crate::engine::resources::ensure_unicode_font_registered(cx);
                }
                model::normalize_loaded_font(&mut a, self.content.chinese);
                let mut row = Row::default();
                row.update_from(&a);
                self.content.rows.push(row);
                self.content.annotations.insert(a.id.clone(), a);
            }
            if in_project && !self.content.rows.is_empty() {
                let _ = self.save_active_project_spec_sync(Some(&format!("{name}（注释）")));
            }
            self.saved = self.content.revision;
            self.restyle();
        }
        self.push_grid_reset(w, cx);
        self.set_selected(None, w, cx);
        self.set_page(0, w, cx);
        self.page_scroll.set_offset(point(px(0.), px(0.)));
        if let Some(proj) = self.active_project.as_ref() {
            w.set_window_title(&format!("aCRF · {}", proj.name));
            self.message(format!("已更新项目 PDF：{} · {} 页", name, self.pages.len()), false, cx);
        } else {
            w.set_window_title(&format!("aCRF · {name}"));
            self.message(format!("已打开 {name} · {} 页", self.pages.len()), false, cx);
        }
    }

    fn file_action(&mut self, action: FileAction, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy { return; }
        let has_pdf = !self.pages.is_empty();
        if self.active_project.is_some() {
            match action {
                FileAction::Open if has_pdf => {
                    self.confirm(
                        "替换当前项目的 PDF？",
                        "新 PDF 将存入当前项目数据库，现有 Spec 数据将保留。",
                        "继续",
                        false,
                        w,
                        cx,
                        move |s, w, cx| s.pick_file(action, w, cx),
                    );
                }
                FileAction::Import if !self.content.rows.is_empty() => {
                    self.confirm(
                        "替换当前项目的 Spec？",
                        "导入的新 Spec 将覆盖当前项目表格并同步到数据库。",
                        "继续",
                        true,
                        w,
                        cx,
                        move |s, w, cx| s.pick_file(action, w, cx),
                    );
                }
                FileAction::Save(_) if !has_pdf => {}
                _ => self.pick_file(action, w, cx),
            }
            return;
        }
        let replaces = matches!(action, FileAction::Import) || (matches!(action, FileAction::Open) && has_pdf);
        if replaces && self.dirty(cx) {
            self.confirm("替换当前内容？", "未保存的修改将丢失。", "继续", true, w, cx, move |s,w,cx| s.pick_file(action,w,cx));
        } else if !matches!(action, FileAction::Save(_)) || has_pdf {
            self.pick_file(action, w, cx);
        }
    }

    fn pick_file(&mut self, action: FileAction, w: &mut Window, cx: &mut Context<Self>) {
        self.busy = true;
        let mut picker = AsyncFileDialog::new().set_parent(w);
        if let Some(dir) = self.path.as_deref().and_then(Path::parent) { picker = picker.set_directory(dir); }
        cx.notify();
        cx.spawn_in(w, async move |view, cx| {
            let file = match action {
                FileAction::Open => picker.set_title("打开 aCRF PDF").add_filter("PDF", &["pdf"]).pick_file().await,
                FileAction::Import => picker.set_title("导入注释 Spec").add_filter("Excel Spec", &["xlsx"]).pick_file().await,
                FileAction::Export => picker.set_title("导出注释 Spec").add_filter("Excel Spec", &["xlsx"]).set_file_name("acrf-annotations.xlsx").save_file().await,
                FileAction::Save(flatten) => picker.set_title(if flatten { "另存 Flatten PDF" } else { "另存可编辑 PDF" })
                    .add_filter("PDF", &["pdf"]).set_file_name(if flatten { "acrf_flatten.pdf" } else { "acrf_editable.pdf" }).save_file().await,
            };
            let _ = view.update_in(cx, move |this,w,cx| match file {
                Some(file) => this.run_file(action, file.path().to_owned(), w, cx),
                None => { this.busy = false; cx.notify(); }
            });
        }).detach();
    }

    fn run_file(&mut self, action: FileAction, mut path: PathBuf, w: &mut Window, cx: &mut Context<Self>) {
        enum ResultData { Open(Opened), Rows(Vec<Row>), Written }
        if path.extension().is_none() {
            match action {
                FileAction::Export => { path.set_extension("xlsx"); }
                FileAction::Save(_) => { path.set_extension("pdf"); }
                _ => {}
            }
        }
        let rows = matches!(action, FileAction::Export).then(|| self.content.rows.clone());
        let annotations = matches!(action, FileAction::Save(_)).then(|| self.all_annotations());
        let target = path.clone();
        let active_project_id = self.active_project.as_ref().map(|p| p.id.clone());
        let project_store = self.project_store.clone();
        let db_index = self.database;
        let by_form = self.content.by_form;
        let chinese = self.content.chinese;
        self.message(match action { FileAction::Open => "正在加载 PDF…", FileAction::Import => "正在导入 Spec…",
            FileAction::Export => "正在导出 Spec…", FileAction::Save(_) => "正在写入 PDF…" }, false, cx);
        let task = work(self.worker.clone(), cx, move |worker| match action {
            FileAction::Open => {
                let (opened, bytes) = worker.open_path(&target)?;
                if let (Some(pid), Some(store)) = (active_project_id.as_deref(), project_store.as_ref()) {
                    let pdf_name = filename(&target);
                    let mut guard = store.lock().map_err(|_| "无法访问项目数据库。".to_owned())?;
                    guard.update_project_pdf(pid, &pdf_name, &bytes)?;
                }
                Ok(ResultData::Open(opened))
            }
            FileAction::Import => {
                let rows = worker.run(|e| e.import(&target))?;
                if let (Some(pid), Some(store)) = (active_project_id.as_deref(), project_store.as_ref()) {
                    let spec_name = filename(&target);
                    let mut guard = store.lock().map_err(|_| "无法访问项目数据库。".to_owned())?;
                    guard.update_project_spec(pid, Some(&spec_name), &rows, db_index, by_form, chinese)?;
                }
                Ok(ResultData::Rows(rows))
            }
            FileAction::Export => worker.run(|e| e.export(&target, &rows.unwrap())).map(|_| ResultData::Written),
            FileAction::Save(flatten) => worker.run(|e| e.save(&target, flatten, &annotations.unwrap())).map(|_| ResultData::Written),
        });
        cx.spawn_in(w, async move |view,cx| {
            let result = task.await;
            let _ = view.update_in(cx, move |this,w,cx| {
                this.busy = false;
                match result {
                    Ok(ResultData::Open(opened)) => {
                        this.open(path, opened, w, cx);
                        if let Some(pid) = this.active_project.as_ref().map(|p| p.id.clone())
                            && let Some(store) = this.project_store.as_ref()
                            && let Ok(guard) = store.lock()
                            && let Ok(summary) = guard.get_summary(&pid)
                        {
                            this.active_project = Some(summary);
                        }
                        this.refresh_project_list();
                    }
                    Ok(ResultData::Rows(rows)) => {
                        let n = rows.len();
                        this.spec_name = Some(filename(&path));
                        this.replace_rows(rows, w, cx);
                        if let Some(pid) = this.active_project.as_ref().map(|p| p.id.clone())
                            && let Some(store) = this.project_store.as_ref()
                            && let Ok(guard) = store.lock()
                            && let Ok(summary) = guard.get_summary(&pid)
                        {
                            this.active_project = Some(summary);
                            this.saved = this.content.revision;
                        }
                        this.refresh_project_list();
                        if this.active_project.is_some() {
                            this.message(format!("已导入 {n} 行 Spec 并同步到数据库。"), false, cx);
                        } else {
                            this.message(format!("已导入 {n} 行 Spec。"), false, cx);
                        }
                    }
                    Ok(ResultData::Written) => {
                        // Flatten is a distribution copy; keep the unsaved-edit warning.
                        if matches!(action, FileAction::Export) || (matches!(action, FileAction::Save(false)) && this.content.rows.iter().all(|r| {
                            this.content.annotations.contains_key(&r.annotation_unique_id) && r.form_name.is_none() && r.annotation_text_domain.is_empty()
                                && r.var_name.is_empty() && r.text.is_empty() && r.kind.is_empty() && r.form_outline.is_empty()
                        })) { this.saved = this.content.revision; }
                        let suffix = match action {
                            FileAction::Save(true) if this.dirty(cx) => "（Flatten 不保留可编辑注释）",
                            FileAction::Save(false) if this.dirty(cx) => "（请另存 Spec 以保留表格字段）",
                            _ => "",
                        };
                        this.message(format!("已写入：{}{suffix}", filename(&path)), false, cx);
                    }
                    Err(err) => this.message(err, true, cx),
                }
                this.ensure_render(w, cx);
            });
        }).detach();
    }

    fn extract(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.pages.is_empty() { return; }
        if !self.content.rows.is_empty() && (self.dirty(cx) || self.active_project.is_some()) {
            self.confirm("开始 CRF 抽取？", "抽取成功且有结果时会替换当前表格及注释。", "开始抽取", false, w, cx, Self::run_extract);
        } else { self.run_extract(w,cx); }
    }

    fn run_extract(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.pages.is_empty() { return; }
        let database = DATABASES[self.database];
        self.busy = true;
        self.message(format!("正在抽取 {database} CRF…"), false, cx);
        let task = work(self.worker.clone(), cx, move |worker| worker.run(|e| e.extract(database)));
        cx.spawn_in(w, async move |view,cx| {
            let result = task.await;
            let _ = view.update_in(cx, move |this,w,cx| {
                this.busy = false;
                match result {
                    Ok(rows) if rows.is_empty() => this.message("没有抽取到内容，当前表格未被替换。", false, cx),
                    Ok(rows) => {
                        let n = rows.len();
                        let label = format!("{database} 抽取");
                        this.spec_name = Some(label.clone());
                        this.replace_rows(rows, w, cx);
                        if this.active_project.is_some() {
                            if this.save_active_project_spec_sync(Some(&label)).is_ok() {
                                this.saved = this.content.revision;
                            }
                            this.message(format!("{database} 抽取完成：{n} 行（已同步到数据库）。"), false, cx);
                        } else {
                            this.message(format!("{database} 抽取完成：{n} 行。"), false, cx);
                        }
                    }
                    Err(e) => this.message(e, true, cx),
                }
                this.ensure_render(w, cx);
            });
        }).detach();
    }

    fn set_page(&mut self, page: usize, w: &mut Window, cx: &mut Context<Self>) {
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
            cx.spawn_in(w, async move |view, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(100))
                    .await;
                let _ = view.update_in(cx, move |this, w, cx| {
                    if this.zoom_render_seq == seq {
                        this.zoom_debouncing = false;
                        this.ensure_render(w, cx);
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

    fn sync_page_from_scroll(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.pages.is_empty() { return; }
        let offset_y = self.page_scroll.offset().y;
        if (f32::from(offset_y) - f32::from(self.last_scroll_y)).abs() <= 0.5 { return; }
        self.last_scroll_y = offset_y;
        let slots = page_layout(&self.pages, self.zoom).0;
        let view_top = (-f32::from(offset_y)).max(0.);
        let view_h = f32::from(self.page_scroll.bounds().size.height).max(0.);
        let active = dominant_page(&slots, view_top, view_top + view_h, self.page);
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

    fn toggle_language(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.content.rows.is_empty() { self.record(); }
        self.content.chinese = !self.content.chinese;
        if self.content.chinese {
            crate::engine::resources::ensure_unicode_font_registered(cx);
        }
        for row in &self.content.rows {
            if let Some(a) = self.content.annotations.get_mut(&row.annotation_unique_id) {
                if (a.height - model::annotation_height(row.line, !self.content.chinese)).abs() < 0.1 {
                    a.height = model::annotation_height(row.line, self.content.chinese);
                }
                model::normalize_loaded_font(a, self.content.chinese);
                if row.width == 0 { a.width = model::text_width(&a.text, a.font_size, self.content.chinese, a.is_bold); }
            }
        }
        self.restyle();
        self.push_grid_rows(w, cx);
        self.set_selected(self.selected, w, cx);
    }

    fn render_key_for(&self, page: usize, w: &Window) -> Option<RenderKey> {
        let p = self.pages.get(page)?;
        let max_edge = f64::from(crate::engine::pdfium::MAX_RENDER_LONG_EDGE);
        let scale = (BASE_SCALE * self.zoom * f64::from(w.scale_factor())).min(max_edge / p.width.max(p.height));
        Some(RenderKey { document: self.document, page, scale: (scale * 10_000.).round().max(1.) as u32 })
    }

    fn visible_and_prefetch_pages(&self) -> (std::ops::Range<usize>, std::ops::Range<usize>) {
        let slots = page_layout(&self.pages, self.zoom).0;
        let view_top = (-f32::from(self.page_scroll.offset().y)).max(0.);
        let view_h = f32::from(self.page_scroll.bounds().size.height).max(0.);
        let visible = visible_page_range(&slots, view_top, view_top + view_h, 0.0, self.page);
        let prefetch = visible.start.saturating_sub(1)..(visible.end + 1).min(self.pages.len());
        (visible, prefetch)
    }

    fn ensure_render(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.loading.is_some() || self.busy || self.pages.is_empty() { return; }
        let (visible, prefetch) = self.visible_and_prefetch_pages();
        let mut candidates: Vec<usize> = visible.clone().collect();
        candidates.sort_by_key(|p| p.abs_diff(self.page));
        for p in prefetch {
            if !visible.contains(&p) {
                candidates.push(p);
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
        self.loading = Some(key);
        let task = work(self.worker.clone(), cx, move |worker| {
            let f = worker.run(|e| e.render(key.page, f64::from(key.scale)/10_000.))?;
            let len = f.pixels.len();
            let data = image::RgbaImage::from_raw(f.width, f.height, f.pixels).ok_or("无效 PDF 图像")?;
            Ok((Arc::new(RenderImage::new(vec![image::Frame::new(data)])), len))
        });
        cx.spawn_in(w, async move |view, cx| {
            let result = task.await;
            let _ = view.update_in(cx, move |this, w, cx| {
                this.loading = None;
                if this.document == key.document {
                    match result {
                        Ok((image, len)) => {
                            // Drop stale-scale textures for the same page immediately to save iGPU shared VRAM.
                            let mut idx = 0;
                            while idx < this.cache.len() {
                                if this.cache[idx].0.document == key.document && this.cache[idx].0.page == key.page {
                                    if let Some((_, old, _)) = this.cache.remove(idx) {
                                        cx.drop_image(old, Some(w));
                                    }
                                } else {
                                    idx += 1;
                                }
                            }
                            let (visible, _) = this.visible_and_prefetch_pages();
                            while this.cache.len() >= 10
                                || this.cache.iter().map(|(_, _, n)| *n).sum::<usize>() + len > 96 * 1024 * 1024
                            {
                                let evict_idx = this.cache.iter().position(|(k, _, _)| !visible.contains(&k.page)).unwrap_or(0);
                                if let Some((_, old, _)) = this.cache.remove(evict_idx) {
                                    cx.drop_image(old, Some(w));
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
                this.ensure_render(w, cx);
                cx.notify();
            });
        }).detach();
    }

    fn styled_annotation(&self, a: &Annotation) -> Annotation {
        let mut a = a.clone();
        if let Some(color) = self.colors.get(&a.id) { a.background_color_hex = (*color).into(); }
        a
    }

    fn all_annotations(&self) -> Vec<Annotation> {
        self.content.rows.iter().filter_map(|r| self.content.annotations.get(&r.annotation_unique_id)).map(|a| self.styled_annotation(a))
            .chain(self.labels.iter().cloned()).collect()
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
        let filtered = || self.content.rows.iter().enumerate().rev().filter_map(|(i,r)| {
            self.content.annotations.get(&r.annotation_unique_id).filter(|a| a.page_index == page_idx).map(|a| (i,a))
        });
        let hit = filtered().find_map(|(i,a)| {
            let ([x,y],[width,height]) = page.display_box(a);
            (p[0] >= x && p[0] <= x+width && p[1] >= y && p[1] <= y+height).then_some((i,DragKind::Box))
        }).or_else(|| filtered().find_map(|(i,a)| {
            if !a.callout.callout_enabled { return None; }
            let (start, anchor, tail) = a.callout_geometry();
            let near = |x,y| segment_distance(p, page.to_display(x), page.to_display(y)) <= 6./(BASE_SCALE*self.zoom);
            (near(start,anchor) || tail.windows(2).any(|s| near(s[0],s[1]))).then_some((i,DragKind::Callout))
        }));
        if let Some((i,kind)) = hit {
            if self.select(i, false, w, cx) && self.edit_pdf {
                let id = self.content.rows[i].annotation_unique_id.clone();
                if let Some(a) = self.content.annotations.get(&id).filter(|a| a.page_index == page_idx) {
                    self.drag = Some(Drag { id, start: pdf, original: a.clone(), candidate: a.clone(), kind });
                }
            }
        } else if self.edit_pdf && e.click_count == 2 { self.new_row(Some((page_idx, p)), w, cx); }
    }

    fn mouse_move(&mut self, e: &MouseMoveEvent, w: &mut Window, cx: &mut Context<Self>) {
        if self.scrub.is_some() {
            self.move_scrub(e, w, cx);
            return;
        }
        if self.dock_split.is_some() || self.dock_drag.is_some() {
            let pointer = self.pointer_to_dock(w, e.position, false);
            if self.dock_split.is_some() { self.update_split_drag(pointer, cx); }
            else { self.update_header_drag(pointer, cx); }
            return;
        }
        let Some(page_idx) = self.drag.as_ref().map(|d| d.original.page_index) else { return; };
        if e.pressed_button != Some(MouseButton::Left) { self.finish_drag(w,cx); return; }
        let Some(p) = self.local_on(page_idx, e.position) else { return; };
        let Some(page) = self.pages.get(page_idx) else { return; };
        let pdf = page.to_pdf(p);
        let drag = self.drag.as_mut().unwrap();
        let [dx,dy] = [pdf[0]-drag.start[0],pdf[1]-drag.start[1]];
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

    fn finish_drag(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.take() else { return; };
        if drag.original == drag.candidate { return; }
        let Some(i) = self.content.rows.iter().position(|r| r.annotation_unique_id == drag.id) else { return; };
        self.record();
        // Keep automatic Spec width and custom line settings when only moving geometry.
        let row = &mut self.content.rows[i];
        row.x = drag.candidate.pdf_x.round() as i32;
        row.y = drag.candidate.pdf_y.round() as i32;
        if matches!(drag.kind, DragKind::Callout) { row.callout.clone_from(&drag.candidate.callout); }
        self.content.annotations.insert(drag.id, drag.candidate);
        self.restyle();
        self.push_grid_rows(w, cx);
        self.set_selected(Some(i), w, cx);
        self.message("已移动注释，可撤销。", false, cx);
    }

    fn sync_domain_input(&self, axis: usize, w: &mut Window, cx: &mut Context<Self>) {
        let text = self.domain_offsets[axis].to_string();
        let input = self.domain_inputs[axis].clone();
        if input.read(cx).value().as_ref() != text {
            input.update(cx, |s, cx| s.set_value(text, w, cx));
        }
    }

    fn apply_domain_offset(&mut self, axis: usize, value: i32, w: &mut Window, cx: &mut Context<Self>) -> bool {
        let value = value.clamp(0, dock::MAX_DOMAIN_OFFSET);
        if self.domain_offsets[axis] == value { return false; }
        self.domain_offsets[axis] = value;
        self.sync_domain_input(axis, w, cx);
        self.restyle();
        cx.notify();
        true
    }

    fn save_domain_offset_settings(&mut self, cx: &mut Context<Self>) {
        match dock::save_domain_offsets(self.domain_offsets) {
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

    fn commit_domain_input(&mut self, axis: usize, announce_invalid: bool, w: &mut Window, cx: &mut Context<Self>) {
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
            self.commit_domain_offset(axis, dock::DEFAULT_DOMAIN_OFFSET, w, cx);
            return;
        }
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
        // Shift scrubs in steps of 10 and snaps onto the 10px grid, like Avalonia's ScrubInput.
        let amount = if e.modifiers.shift { 10. } else { 1. };
        scrub.raw += f64::from(x - scrub.last_x) / 2. * amount;
        scrub.last_x = x;
        let snapped = (scrub.raw / amount).round() * amount;
        let value = snapped.clamp(0., f64::from(dock::MAX_DOMAIN_OFFSET)) as i32;
        if value == scrub.value {
            self.scrub = Some(scrub);
            return;
        }
        self.scrub = Some(ScrubDrag { value, ..scrub });
        self.apply_domain_offset(scrub.axis, value, w, cx);
    }

    fn finish_scrub(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(scrub) = self.scrub.take() else { return; };
        if scrub.active {
            // The dragged value was already applied live; release only persists it.
            self.sync_domain_input(scrub.axis, w, cx);
            if scrub.value != scrub.start {
                self.save_domain_offset_settings(cx);
            }
        } else {
            // A plain click on the label focuses the number and selects its text.
            self.domain_inputs[scrub.axis].update(cx, |s, cx| {
                s.focus(w, cx);
                s.select_all(w, cx);
            });
            cx.notify();
        }
    }
}

fn filename(path: &Path) -> String { path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned() }

fn segment_distance([px,py]: Coord, [ax,ay]: Coord, [bx,by]: Coord) -> f64 {
    let (dx,dy) = (bx-ax,by-ay);
    let t = (((px-ax)*dx + (py-ay)*dy) / (dx*dx + dy*dy).max(1e-12)).clamp(0.,1.);
    (px-ax-t*dx).hypot(py-ay-t*dy)
}

fn color(value: &str, default: u32) -> Rgba {
    let value = value.trim_start_matches('#');
    match (value.len(), u32::from_str_radix(value,16)) {
        (8, Ok(argb)) => rgba(argb.rotate_left(8)),
        (6, Ok(value)) => rgb(value),
        _ => rgb(default),
    }
}

static APP_LOGO: std::sync::LazyLock<Arc<Image>> = std::sync::LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Png,
        include_bytes!("../assets/app-logo.png").to_vec(),
    ))
});

fn app_logo(size: f32) -> Img {
    img(APP_LOGO.clone()).size(px(size)).flex_shrink_0().rounded(px(3.))
}

fn icon_svg(icon: LucideIcon, size: f32, color: Rgba) -> Svg {
    lucide(icon).size(px(size)).flex_shrink_0().text_color(color)
}

fn button_content(icon: LucideIcon, label: impl Into<SharedString>, color: Rgba) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(5.))
        .child(icon_svg(icon, 13., color))
        .child(label.into())
}

fn btn_fg(theme: &UiTheme, variant: ButtonVariant) -> Rgba {
    match variant {
        ButtonVariant::Default => theme.colors.primary_foreground,
        ButtonVariant::Secondary => theme.colors.secondary_foreground,
        ButtonVariant::Destructive => theme.colors.destructive,
        _ => theme.colors.foreground,
    }
}

fn muted(text: impl Into<SharedString>, theme: &UiTheme) -> Div {
    div().text_color(theme.colors.muted_foreground).text_size(px(12.)).child(text.into())
}

fn domain_scrub_field(axis: usize, label: &'static str, aria: &'static str, input: &Entity<InputState>, theme: &UiTheme, ready: bool, cx: &mut Context<Workspace>) -> Div {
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

fn domain_position_control(offsets: &[Entity<InputState>; 2], theme: &UiTheme, ready: bool, cx: &mut Context<Workspace>) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .child(icon_svg(LucideIcon::Move, 13., theme.colors.muted_foreground))
        .child(div().text_size(px(12.)).text_color(theme.colors.muted_foreground).child("Domain 位置"))
        .child(domain_scrub_field(0, "X", "Domain 水平偏移", &offsets[0], theme, ready, cx))
        .child(domain_scrub_field(1, "Y", "Domain 垂直偏移", &offsets[1], theme, ready, cx))
}

fn annotation_element(a: &Annotation, page: &Page, scale: f64, selected: bool) -> Div {
    let ([x, y], [width, height]) = page.display_box(a);
    let dip = |p: f64| px((p * scale) as f32);
    let border_w = dip(1.).max(px(1.));
    let font_size = a.font_size.clamp(1., 144.);
    let box_w = dip(width);
    let box_h = dip(height);
    let box_el = div()
        .overflow_hidden()
        .border(border_w)
        .border_color(color(&a.font_color_hex, 0x222222))
        .when(a.border_style == Border::Dashed, |d| d.border_dashed())
        .bg(color(&a.background_color_hex, 0xbfffff))
        .flex()
        .flex_col()
        .px(dip(1.5))
        .py(dip(0.5))
        .text_color(color(&a.font_color_hex, 0))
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
    fn preview(&self, w: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = UiTheme::read(cx).clone();
        let enabled = !self.busy && !self.pages.is_empty();
        let outline_fg = btn_fg(&theme, ButtonVariant::Outline);
        let ghost_fg = btn_fg(&theme, ButtonVariant::Ghost);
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
                    .on_click(cx.listener(|s, _, w, cx| s.set_page(s.page - 1, w, cx)))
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
            .child(muted(format!("/ {}", self.pages.len()), &theme))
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
                    .on_click(cx.listener(|s, _, w, cx| {
                        let size = s.page_scroll.bounds().size;
                        let p = &s.pages[s.page];
                        let fit = (f64::from(f32::from(size.width) - 2. * GUTTER) / p.width)
                            .min(f64::from(f32::from(size.height) - 2. * GUTTER) / p.height)
                            / BASE_SCALE;
                        s.set_zoom(fit, None, false, w, cx);
                        s.set_page(s.page, w, cx);
                    }))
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
        let mut viewport = div().id("paper-scroll").size_full()
            .overflow_scroll().track_scroll(&self.page_scroll).bg(theme.colors.muted);
        let mut visible_error: Option<String> = None;
        if !self.pages.is_empty() {
            let scale = BASE_SCALE * self.zoom;
            let (slots, content_width, content_height) = page_layout(&self.pages, self.zoom);
            let view_top = (-f32::from(self.page_scroll.offset().y)).max(0.);
            let view_bottom = view_top + f32::from(self.page_scroll.bounds().size.height).max(0.);
            let dom_range = visible_page_range(&slots, view_top, view_bottom, 240.0, self.page);
            let visible = visible_page_range(&slots, view_top, view_bottom, 0.0, self.page);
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

            if !dom_range.is_empty() && dom_range.start > 0 {
                let top_h = (slots[dom_range.start].top - GUTTER - PAGE_GAP).max(0.0);
                stack = stack.child(div().flex_none().w(px(1.)).h(px(top_h)));
            }

            for page_idx in dom_range.clone() {
                let slot = slots[page_idx];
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
                let annotations: Vec<Annotation> = self
                    .annots_by_page
                    .get(&page_idx)
                    .map(|ids| {
                        ids.iter()
                            .filter_map(|id| self.content.annotations.get(id))
                            .map(|a| {
                                self.styled_annotation(
                                    self.drag.as_ref().filter(|d| d.id == a.id).map_or(a, |d| &d.candidate),
                                )
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let labels: Vec<&Annotation> = self
                    .labels_by_page
                    .get(&page_idx)
                    .map(|idxs| idxs.iter().filter_map(|&i| self.labels.get(i)).collect())
                    .unwrap_or_default();
                let strokes: Vec<_> = annotations.iter().filter(|a| a.callout.callout_enabled).map(|a| {
                    let (start, anchor, tail) = a.callout_geometry();
                    (color(&a.font_color_hex, 0), [start, anchor].map(|p| page.to_display(p)), tail.into_iter().map(|p| page.to_display(p)).collect::<Vec<_>>())
                }).collect();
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
                paper = paper.child(canvas(move |bounds, _, _| {
                    bounds_map.borrow_mut().insert(page_idx, bounds);
                }, move |bounds, _, w, _| {
                    for (color, line, tail) in strokes {
                        for path in [&line[..], &tail[..]] {
                            let mut builder = PathBuilder::stroke(px((scale as f32).max(1.)));
                            let p = |[x, y]: Coord| bounds.origin + point(px((x * scale) as f32), px((y * scale) as f32));
                            if let Some((&first, rest)) = path.split_first() {
                                builder.move_to(p(first));
                                for &next in rest { builder.line_to(p(next)); }
                                if let Ok(path) = builder.build() { w.paint_path(path, color); }
                            }
                        }
                    }
                }).absolute().top_0().left_0().size_full());
                let selected_annot = annotations.iter().find(|a| selected == Some(a.id.as_str()));
                paper = paper
                    .children(annotations.iter().filter(|a| selected != Some(a.id.as_str())).map(|a| annotation_element(a, page, scale, false)))
                    .children(labels.into_iter().map(|a| annotation_element(a, page, scale, false)))
                    .when_some(selected_annot, |d, a| d.child(annotation_element(a, page, scale, true)));
                if cached.is_none() && current_error.is_none() {
                    paper = paper.child(div().absolute().top_4().left_4().px_3().py(px(6.)).rounded(theme.radius.md)
                        .bg(theme.colors.popover).border_1().border_color(theme.colors.border).shadow(theme.shadows.sm.to_vec())
                        .child(muted("正在渲染…", &theme)));
                }
                stack = stack.child(paper);
            }
            if !dom_range.is_empty() && dom_range.end < slots.len() {
                let last_vis = slots[dom_range.end - 1];
                let bottom_h = (content_height - GUTTER - (last_vis.top + last_vis.height) - PAGE_GAP).max(0.0);
                stack = stack.child(div().flex_none().w(px(1.)).h(px(bottom_h)));
            }
            viewport = viewport.child(stack);
        } else {
            let open_fg = btn_fg(&theme, ButtonVariant::Default);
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

    // ---- Dock -------------------------------------------------------------

    fn dock(&self, id: DockId) -> &DockState { &self.docks[id.index()] }

    fn save_dock_settings(&self) {
        let _ = dock::save_saved(&self.docks[0], &self.docks[1]);
    }

    /// Dock area rect in dock-area-local coordinates (4 px inset like Avalonia's `PanelDock Margin="4"`).
    fn dock_area_rect(&self) -> dock::Rect {
        let bounds = self.dock_area.get();
        let w = f64::from(f32::from(bounds.size.width));
        let h = f64::from(f32::from(bounds.size.height));
        dock::Rect::new(4., 4., (w - 8.).max(0.), (h - 8.).max(0.))
    }

    /// Convert a pointer position from the window that produced the event into
    /// dock-area-local coordinates of the main window.
    fn pointer_to_dock(&self, window: &Window, position: Point<Pixels>, from_floating: bool) -> (f64, f64) {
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

    fn update_split_drag(&mut self, pointer: (f64, f64), cx: &mut Context<Self>) {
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
        // Like Avalonia, a maximized floating window can't be dragged by its header.
        if from_floating && window.is_maximized() {
            cx.stop_propagation();
            return;
        }
        let pointer = self.pointer_to_dock(window, e.position, from_floating);
        self.dock_drag = Some(HeaderDrag { dock, from_floating, press: pointer, pointer, active: false, preview: None });
        cx.stop_propagation();
    }

    fn update_header_drag(&mut self, pointer: (f64, f64), cx: &mut Context<Self>) {
        if self.dock_drag.is_none() { return; }
        let area = self.dock_area_rect();
        let mut preview = None;
        for side in DockSide::ALL {
            if dock::indicator_rect(area, side).contains(pointer.0, pointer.1) { preview = Some(side); }
        }
        let Some(drag) = self.dock_drag.as_mut() else { return; };
        drag.pointer = pointer;
        if !drag.active {
            if (pointer.0 - drag.press.0).abs() < 8. && (pointer.1 - drag.press.1).abs() < 8. { return; }
            drag.active = true;
        }
        drag.preview = preview;
        cx.notify();
    }

    fn finish_dock_pointer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
                    self.docks[DockId::Pdf.index()].restore_docked();
                    self.docks[DockId::Panel.index()].dock_to(side.swap_for_host());
                    self.close_floating(DockId::Pdf, window, cx);
                } else {
                    let was_floating = self.docks[DockId::Panel.index()].layout == DockLayout::Floating;
                    self.docks[DockId::Panel.index()].dock_to(side);
                    if was_floating { self.close_floating(DockId::Panel, window, cx); }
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

    fn pointer_up(&mut self, w: &mut Window, cx: &mut Context<Self>) {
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
        if self.floating.iter().any(|f| f.dock == dock) { return; }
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
        let window_bounds = if state.floating_maximized { WindowBounds::Maximized(bounds) } else { WindowBounds::Windowed(bounds) };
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
                let Some(handle) = handle else { return; };
                let any: AnyWindowHandle = handle.into();
                if this.docks[dock.index()].layout != DockLayout::Floating {
                    let _ = any.update(cx, |_, window, _| window.remove_window());
                } else {
                    // Capture the initial bounds right away; the bounds observer only
                    // fires on later move/resize events.
                    if let Ok((bounds, maximized)) = any.update(cx, |_, window, _| (window.window_bounds(), window.is_maximized())) {
                        this.on_floating_bounds(dock, bounds, maximized, cx);
                    }
                    this.floating.push(FloatingWindow { dock, window: any });
                    cx.notify();
                }
            });
        }).detach();
    }

    /// Close the floating window of `dock`. A window can only be updated while it
    /// is not on the update stack, so closing the window that produced the current
    /// event marks that window directly.
    fn close_floating(&mut self, dock: DockId, current: &mut Window, cx: &mut Context<Self>) {
        if let Some(pos) = self.floating.iter().position(|f| f.dock == dock) {
            let entry = self.floating.remove(pos);
            Self::remove_window_handle(entry.window, current, cx);
        }
    }

    fn close_all_floating(&mut self, current: &mut Window, cx: &mut Context<Self>) {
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

    fn on_window_closed(&mut self, id: WindowId, cx: &mut Context<Self>) {
        if let Some(pos) = self.floating.iter().position(|f| f.window.window_id() == id) {
            let entry = self.floating.remove(pos);
            self.docks[entry.dock.index()].restore_docked();
            self.save_dock_settings();
            cx.notify();
        }
    }

    fn on_floating_bounds(&mut self, dock: DockId, bounds: WindowBounds, maximized: bool, _cx: &mut Context<Self>) {
        if self.docks[dock.index()].layout != DockLayout::Floating { return; }
        let state = &mut self.docks[dock.index()];
        // While maximized only the flag is remembered; the normal position and
        // size are kept so un-maximizing or restoring returns to them.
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

    fn dock_area(&self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = UiTheme::read(cx).clone();
        let bounds_cell = self.dock_area.clone();
        div().id("dock-area").flex().flex_col().flex_1().min_h_0().min_w_0().mx(px(10.)).mt(px(8.)).mb(px(8.))
            .bg(theme.colors.muted.opacity(0.45)).border_1().border_color(theme.colors.border).rounded(theme.radius.xl).overflow_hidden()
            .child(div().relative().flex().flex_col().flex_1().min_h_0().min_w_0()
                .child(canvas(move |bounds, _, _| bounds_cell.set(bounds), |_, _, _, _| {}).absolute().top_0().left_0().size_full())
                .child(self.dock_scene(w, cx)))
    }

    fn dock_scene(&self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let area = self.dock_area_rect();
        let panel_state = self.dock(DockId::Panel);
        let panel_override = self.dock_split.as_ref().filter(|d| d.dock == DockId::Panel).map(|d| d.current);
        let layout = dock::layout_rects(area, panel_state, panel_override);
        let dragging = self.dock_drag.as_ref().filter(|d| d.active).map(|d| d.dock);

        // Panes are laid out with flexbox so the first frame is correct before
        // the dock area has been measured.
        let mut content = div().absolute().top(px(4.)).left(px(4.)).right(px(4.)).bottom(px(4.)).flex();
        let split_visible = panel_state.layout != DockLayout::Floating && panel_state.pane_open;
        if !split_visible {
            content = content.flex_col().child(self.render_dock_main(w, cx, dragging));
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
                cx,
            );
            let pane = self.render_dock_pane(
                DockId::Panel,
                dragging == Some(DockId::Panel),
                pane_weight as f32,
                splitter_min as f32,
                horizontal,
                w,
                cx,
            );
            let splitter = self.render_dock_splitter(DockId::Panel, horizontal, cx);
            content = if horizontal { content.flex_row() } else { content.flex_col() };
            content = if layout.pane_first {
                content.child(pane).child(splitter).child(main_slot)
            } else {
                content.child(main_slot).child(splitter).child(pane)
            };
        }

        let mut scene = div().id("dock-scene").absolute().top_0().left_0().size_full().child(content);
        if let Some(drag) = &self.dock_split {
            let theme = UiTheme::read(cx);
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
                scene = scene.child(div().absolute().left(px(left as f32)).top(px(top as f32))
                    .w(px(104.)).h(px(26.)).rounded(theme.radius.md).bg(theme.colors.foreground).shadow(theme.shadows.md.to_vec())
                    .flex().items_center().justify_center().text_color(theme.colors.background).text_size(px(11.)).child(label));
            }
        }
        if let Some(drag) = &self.dock_drag {
            if drag.active {
                let theme = UiTheme::read(cx);
                let host = self.dock(DockId::Panel);
                if let Some(side) = drag.preview {
                    let preview = dock::preview_rect(area, host, side);
                    scene = scene.child(div().absolute()
                        .left(px(preview.x as f32)).top(px(preview.y as f32)).w(px(preview.w as f32)).h(px(preview.h as f32))
                        .rounded(theme.radius.lg).bg(theme.colors.primary.opacity(0.14)).border_1().border_color(theme.colors.primary));
                }
                for side in DockSide::ALL {
                    scene = scene.child(self.render_indicator(dock::indicator_rect(area, side), side, drag.preview == Some(side), &theme));
                }
                let (x, y) = drag.pointer;
                scene = scene.child(div().absolute().left(px((x + 12.) as f32)).top(px((y + 12.) as f32))
                    .h(px(40.)).flex().items_center().gap(px(8.)).px(px(14.))
                    .bg(theme.colors.primary).rounded(theme.radius.md)
                    .shadow(theme.shadows.lg.to_vec())
                    .child(icon_svg(LucideIcon::Move, 14., theme.colors.primary_foreground))
                    .child(div().max_w(px(220.)).truncate().text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD).text_color(theme.colors.primary_foreground).child(drag.dock.title())));
            }
        }
        scene
    }

    /// PanelDock's main content: the nested PDF dock (or nothing when the PDF pane floats).
    fn render_dock_main(&self, w: &mut Window, cx: &mut Context<Self>, dragging: Option<DockId>) -> impl IntoElement + use<> {
        let mut main = div().size_full().flex().flex_col();
        if self.dock(DockId::Pdf).layout != DockLayout::Floating {
            main = main.child(self.render_dock_pane(DockId::Pdf, dragging == Some(DockId::Pdf), 1., 0., true, w, cx));
        }
        main
    }

    /// The nested PDF dock as a weighted flex child of the split layout. When the
    /// PDF pane floats, an empty slot keeps its share of the area (matching
    /// Avalonia's `PdfDock` without `MainContent`).
    fn render_pdf_slot(&self, dock: DockId, hidden: bool, weight: f32, min: f32, horizontal: bool, w: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if self.dock(dock).layout != DockLayout::Floating {
            return self.render_dock_pane(dock, hidden, weight, min, horizontal, w, cx);
        }
        let mut slot = div().flex().flex_col().flex_grow(weight.max(0.0001)).flex_shrink(1.).flex_basis(px(0.));
        slot = if horizontal { slot.h_full().min_w(px(min)) } else { slot.w_full().min_h(px(min)) };
        slot.into_any_element()
    }

    fn render_dock_pane(&self, dock: DockId, hidden: bool, weight: f32, min: f32, horizontal: bool, w: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = UiTheme::read(cx).clone();
        let header = self.dock_header(dock, false, cx);
        let content = self.dock_pane_content(dock, w, cx);
        let mut pane = div().id(("dock-pane", dock.index())).flex().flex_col().overflow_hidden()
            .bg(theme.colors.card).border_1().border_color(theme.colors.border).rounded(theme.radius.lg)
            .shadow(theme.shadows.sm.to_vec())
            .flex_grow(weight.max(0.0001)).flex_shrink(1.).flex_basis(px(0.));
        pane = if horizontal { pane.h_full().min_w(px(min)) } else { pane.w_full().min_h(px(min)) };
        pane.when(hidden, |d| d.opacity(0.))
            .child(header)
            .child(div().flex_1().min_h_0().min_w_0().flex().flex_col().overflow_hidden().child(content))
            .into_any_element()
    }

    fn dock_header(&self, dock: DockId, floating: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = UiTheme::read(cx).clone();
        let leading = match dock {
            DockId::Panel => LucideIcon::Table,
            DockId::Pdf => LucideIcon::FileText,
        };
        let float_icon = if floating { LucideIcon::ArrowDownLeft } else { LucideIcon::ArrowUpRight };
        let float_label = if floating { "停靠回主窗口" } else { "弹出为浮动窗口" };
        div().id(("dock-header", dock.index())).flex_none().h(px(40.)).px_3().flex().items_center().gap(px(8.))
            .bg(theme.colors.card).border_b_1().border_color(theme.colors.border)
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

    fn dock_pane_content(&self, dock: DockId, w: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        match dock {
            DockId::Panel => div().size_full().flex().flex_col().min_h_0().min_w_0()
                .child(self.grid.clone())
                .into_any_element(),
            DockId::Pdf => div().size_full().flex().flex_col().min_h_0().min_w_0().child(self.preview(w, cx)).into_any_element(),
        }
    }

    fn render_dock_splitter(&self, dock: DockId, horizontal: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = UiTheme::read(cx);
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
        let mut splitter = div().id(("dock-splitter", dock.index())).relative().flex_none()
            .flex().items_center().justify_center()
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
                div().w(px(6.)).h(px(36.)).rounded(px(3.)).bg(handle_color)
                    .when(dragging, |d| d.flex().flex_col().items_center().justify_center().gap(px(3.)).children(dots()))
            } else {
                div().w(px(36.)).h(px(6.)).rounded(px(3.)).bg(handle_color)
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
            if vertical { div().w(px(5.)).h(px(24.)).rounded(px(3.)).bg(bar_color) }
            else { div().w(px(24.)).h(px(5.)).rounded(px(3.)).bg(bar_color) }
        };
        let icon = match side {
            DockSide::Top => div().flex().flex_col().items_center().gap(px(2.))
                .child(bar(false)).child(icon_svg(LucideIcon::ArrowUp, 13., arrow_color)),
            DockSide::Bottom => div().flex().flex_col().items_center().gap(px(2.))
                .child(icon_svg(LucideIcon::ArrowDown, 13., arrow_color)).child(bar(false)),
            DockSide::Left => div().flex().flex_row().items_center().gap(px(2.))
                .child(bar(true)).child(icon_svg(LucideIcon::ChevronLeft, 13., arrow_color)),
            DockSide::Right => div().flex().flex_row().items_center().gap(px(2.))
                .child(icon_svg(LucideIcon::ChevronRight, 13., arrow_color)).child(bar(true)),
        };
        div().absolute().left(px(rect.x as f32)).top(px(rect.y as f32)).w(px(rect.w as f32)).h(px(rect.h as f32))
            .rounded(theme.radius.lg).bg(bg).border_1().border_color(border)
            .shadow(theme.shadows.lg.to_vec())
            .flex().items_center().justify_center().child(icon)
    }

    fn render_floating_pane(&mut self, dock: DockId, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if dock == DockId::Pdf {
            self.sync_page_from_scroll(window, cx);
            self.ensure_render(window, cx);
        }
        let theme = UiTheme::read(cx).clone();
        let header = self.dock_header(dock, true, cx);
        let content = self.dock_pane_content(dock, window, cx);
        div().size_full().flex().flex_col().bg(theme.colors.card)
            .child(header)
            .child(div().flex_1().min_h_0().min_w_0().flex().flex_col().overflow_hidden().child(content))
            .into_any_element()
    }

    fn floating_mouse_move(&mut self, e: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.dock_drag.is_none() { return; }
        let pointer = self.pointer_to_dock(window, e.position, true);
        self.update_header_drag(pointer, cx);
    }

    fn floating_pointer_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_dock_pointer(window, cx);
    }

    fn push_grid_rows(&self, w: &mut Window, cx: &mut Context<Self>) {
        let rows = self.content.rows.clone();
        let chinese = self.content.chinese;
        let grid = self.grid.clone();
        w.defer(cx, move |_w, cx| {
            let _ = grid.update(cx, |g, cx| {
                g.chinese = chinese;
                g.set_rows(rows, cx);
            });
        });
    }

    fn push_grid_reset(&self, w: &mut Window, cx: &mut Context<Self>) {
        let rows = self.content.rows.clone();
        let chinese = self.content.chinese;
        let grid = self.grid.clone();
        w.defer(cx, move |w, cx| {
            let _ = grid.update(cx, |g, cx| {
                g.chinese = chinese;
                g.reset(rows, w, cx);
            });
        });
    }

    fn push_grid_select(&self, index: Option<usize>, w: &mut Window, cx: &mut Context<Self>) {
        if self.suppress_select { return; }
        let grid = self.grid.clone();
        w.defer(cx, move |_w, cx| {
            let _ = grid.update(cx, |g, cx| g.select_source(index, cx));
        });
    }

    fn on_grid_event(&mut self, event: &GridEvent, w: &mut Window, cx: &mut Context<Self>) {
        match event {
            GridEvent::RowsChanged { rows, record, message } => {
                if self.busy { return; }
                if *record { self.record(); }
                self.sync_rows_from_grid(rows.clone(), w, cx);
                if !message.is_empty() { self.message(message.clone(), false, cx); }
            }
            GridEvent::SelectionChanged { source } => self.select_from_grid(*source, w, cx),
            GridEvent::Locate { source } => {
                if !self.busy { self.locate(*source, w, cx); }
            }
            GridEvent::Undo => self.history(false, w, cx),
            GridEvent::Redo => self.history(true, w, cx),
            GridEvent::Message { text, error } => self.message(text.clone(), *error, cx),
            GridEvent::Suggest { seq, context } => self.query_suggestions(*seq, context.clone(), w, cx),
        }
    }

    fn query_suggestions(&self, seq: u64, context: String, w: &mut Window, cx: &mut Context<Self>) {
        let worker = self.worker.clone();
        let grid = self.grid.clone();
        let delay = std::time::Duration::from_millis(if context.trim().is_empty() { 0 } else { 120 });
        cx.spawn_in(w, async move |_view, cx| {
            cx.background_executor().timer(delay).await;
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut guard = worker.lock().map_err(|_| "无法访问文档引擎。".to_owned())?;
                    guard.run(|engine| engine.suggest(&context))
                })
                .await;
            let items: Vec<datagrid::SuggestionItem> = match result {
                Ok(list) => list
                    .into_iter()
                    .map(|item| datagrid::SuggestionItem { content: item.content, description: item.description })
                    .collect(),
                Err(_) => Vec::new(),
            };
            let _ = grid.update_in(cx, move |grid, _window, cx| grid.set_suggestions(seq, items, cx));
        })
        .detach();
    }

    fn select_from_grid(&mut self, source: Option<usize>, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy { return; }
        let Some(source) = source else {
            if self.selected.is_some() {
                self.selected = None;
                cx.notify();
            }
            return;
        };
        if source >= self.content.rows.len() { return; }
        if self.selected != Some(source) {
            self.selected = Some(source);
            self.locate(source, w, cx);
            cx.notify();
        }
    }

    fn sync_rows_from_grid(&mut self, rows: Vec<Row>, _w: &mut Window, cx: &mut Context<Self>) {
        if self.content.chinese || rows.iter().any(|r| !r.annotation_text.is_ascii()) {
            crate::engine::resources::ensure_unicode_font_registered(cx);
        }
        let selected_id = self.selected.and_then(|i| self.content.rows.get(i)).map(|r| r.annotation_unique_id.clone());
        let old = std::mem::replace(&mut self.content.rows, rows);
        let old_map: HashMap<String, Row> = old.into_iter().map(|r| (r.annotation_unique_id.clone(), r)).collect();
        let new_ids: HashSet<String> = self.content.rows.iter().map(|r| r.annotation_unique_id.clone()).collect();
        self.content.annotations.retain(|id, _| new_ids.contains(id));
        let pages = self.pages.len();
        let chinese = self.content.chinese;
        let mut updates: Vec<(String, Option<Annotation>)> = Vec::new();
        for row in &self.content.rows {
            let prior = old_map.get(&row.annotation_unique_id);
            if prior == Some(row) { continue; }
            let Some(original) = self.content.annotations.get(&row.annotation_unique_id).cloned() else {
                updates.push((row.annotation_unique_id.clone(), row.to_annotation(pages, chinese)));
                continue;
            };
            let next = row.to_annotation(pages, chinese).map(|mut next| {
                next.font_color_hex.clone_from(&original.font_color_hex);
                next.background_color_hex.clone_from(&original.background_color_hex);
                next.font_size = original.font_size;
                next.font_family.clone_from(&original.font_family);
                next.is_bold = original.is_bold;
                next.horizontal_text_alignment = original.horizontal_text_alignment;
                next.vertical_text_alignment = original.vertical_text_alignment;
                if prior.is_none_or(|p| p.x == row.x) { next.pdf_x = original.pdf_x; }
                if prior.is_none_or(|p| p.y == row.y) { next.pdf_y = original.pdf_y; }
                if prior.is_none_or(|p| p.width == row.width && (row.width != 0 || p.annotation_text == row.annotation_text)) { next.width = original.width; }
                if prior.is_none_or(|p| p.line == row.line) { next.height = original.height; }
                next
            });
            updates.push((row.annotation_unique_id.clone(), next));
        }
        for (id, annotation) in updates {
            match annotation {
                Some(a) => { self.content.annotations.insert(id, a); }
                None => { self.content.annotations.remove(&id); }
            }
        }
        self.restyle();
        self.selected = selected_id.and_then(|id| self.content.rows.iter().position(|r| r.annotation_unique_id == id));
        cx.notify();
    }
}

impl Render for Workspace {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.main_bounds = w.bounds();
        self.sync_page_from_scroll(w, cx);
        self.ensure_render(w, cx);
        let theme = UiTheme::read(cx).clone();
        let ready = !self.busy;
        let has_pdf = !self.pages.is_empty();
        let primary_fg = btn_fg(&theme, ButtonVariant::Default);
        let secondary_fg = btn_fg(&theme, ButtonVariant::Secondary);
        let outline_fg = btn_fg(&theme, ButtonVariant::Outline);
        let ghost_fg = btn_fg(&theme, ButtonVariant::Ghost);
        let is_dark = theme.mode == ThemeMode::Dark;
        let file_label = self
            .pdf_name
            .clone()
            .or_else(|| self.path.as_deref().map(filename))
            .unwrap_or_else(|| "未打开 PDF".to_owned());
        let project_label = self
            .active_project
            .as_ref()
            .map_or_else(|| "未选择项目".to_owned(), |p| p.name.clone());
        let has_project = self.active_project.is_some();

        let title_bar = TitleBar::new()
            .page(true)
            .child(app_logo(16.))
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("aCRF · 注释工作台"),
            )
            .child(div().flex_1())
            .child(
                div()
                    .flex_none()
                    .max_w(px(220.))
                    .overflow_hidden()
                    .when(cfg!(target_os = "windows"), |d| d.occlude())
                    .child(
                        Button::new("titlebar-project")
                            .variant(ButtonVariant::Ghost)
                            .size(ButtonSize::Xs)
                            .aria_label("打开项目管理")
                            .disabled(!ready)
                            .on_click(cx.listener(|s, _, w, cx| s.open_project_manager(w, cx)))
                            .child(
                                Badge::new(project_label)
                                    .variant(if has_project { BadgeVariant::Default } else { BadgeVariant::Outline })
                                    .icon(LucideIcon::FolderKanban),
                            ),
                    ),
            )
            .child(
                div().max_w(px(240.)).overflow_hidden().child(
                    Badge::new(file_label)
                        .variant(if has_pdf { BadgeVariant::Secondary } else { BadgeVariant::Outline })
                        .icon(LucideIcon::FileText),
                ),
            )
            .child(
                div()
                    .flex_none()
                    .pr(px(4.))
                    .when(cfg!(target_os = "windows"), |d| d.occlude())
                    .child(
                        Button::new("theme-toggle")
                            .variant(ButtonVariant::Ghost)
                            .size(ButtonSize::IconXs)
                            .aria_label("切换明暗主题")
                            .on_click(move |_, _, cx| {
                                let next = if UiTheme::read(cx).mode == ThemeMode::Dark {
                                    Appearance::Light
                                } else {
                                    Appearance::Dark
                                };
                                UiTheme::set_appearance(cx, next);
                            })
                            .child(icon_svg(if is_dark { LucideIcon::Sun } else { LucideIcon::Moon }, 14., ghost_fg)),
                    ),
            );

        let toolbar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .px_3()
            .py_2()
            .bg(theme.colors.card)
            .border_b_1()
            .border_color(theme.colors.border)
            .flex_none()
            .child(
                Button::new("projects")
                    .variant(ButtonVariant::Default)
                    .size(ButtonSize::Sm)
                    .aria_label("项目管理")
                    .disabled(!ready)
                    .on_click(cx.listener(|s, _, w, cx| s.open_project_manager(w, cx)))
                    .child(button_content(LucideIcon::FolderKanban, "项目管理", primary_fg)),
            )
            .when(has_project, |d| {
                d.child(
                    Button::new("save-project")
                        .variant(ButtonVariant::Secondary)
                        .size(ButtonSize::Sm)
                        .aria_label("保存项目到数据库")
                        .disabled(!ready)
                        .on_click(cx.listener(|s, _, w, cx| s.save_active_project_manual(w, cx)))
                        .child(button_content(LucideIcon::Database, "保存项目", secondary_fg)),
                )
            })
            .child(Separator::new("sep-proj").vertical().h(px(18.)))
            .child(
                Button::new("open")
                    .variant(ButtonVariant::Outline)
                    .size(ButtonSize::Sm)
                    .aria_label("打开 PDF")
                    .disabled(!ready)
                    .on_click(cx.listener(|s, _, w, cx| s.file_action(FileAction::Open, w, cx)))
                    .child(button_content(LucideIcon::FolderOpen, "打开 PDF", outline_fg)),
            )
            .child(
                Button::new("import")
                    .variant(ButtonVariant::Outline)
                    .size(ButtonSize::Sm)
                    .aria_label("导入 Spec")
                    .disabled(!ready)
                    .on_click(cx.listener(|s, _, w, cx| s.file_action(FileAction::Import, w, cx)))
                    .child(button_content(LucideIcon::FileSpreadsheet, "导入 Spec", outline_fg)),
            )
            .child(
                Button::new("export")
                    .variant(ButtonVariant::Outline)
                    .size(ButtonSize::Sm)
                    .aria_label("导出 Spec")
                    .disabled(!ready || self.content.rows.is_empty())
                    .on_click(cx.listener(|s, _, w, cx| s.file_action(FileAction::Export, w, cx)))
                    .child(button_content(LucideIcon::Download, "导出 Spec", outline_fg)),
            )
            .child(Separator::new("sep-file").vertical().h(px(18.)))
            .child(
                div().w(px(136.)).child(
                    Select::new(&self.database_select)
                        .aria_label("数据库类型")
                        .disabled(!ready)
                        .h(px(28.))
                        .text_size(px(12.)),
                ),
            )
            .child(
                Button::new("extract")
                    .variant(ButtonVariant::Secondary)
                    .size(ButtonSize::Sm)
                    .aria_label("抽取 CRF")
                    .disabled(!ready || !has_pdf)
                    .on_click(cx.listener(|s, _, w, cx| s.extract(w, cx)))
                    .child(button_content(LucideIcon::Sparkles, "抽取 CRF", secondary_fg)),
            )
            .child(Separator::new("sep-save").vertical().h(px(18.)))
            .child(
                Button::new("save")
                    .variant(ButtonVariant::Outline)
                    .size(ButtonSize::Sm)
                    .aria_label("可编辑 PDF")
                    .disabled(!ready || !has_pdf)
                    .on_click(cx.listener(|s, _, w, cx| s.file_action(FileAction::Save(false), w, cx)))
                    .child(button_content(LucideIcon::Save, "可编辑 PDF", outline_fg)),
            )
            .child(
                Button::new("flatten")
                    .variant(ButtonVariant::Outline)
                    .size(ButtonSize::Sm)
                    .aria_label("Flatten PDF")
                    .disabled(!ready || !has_pdf)
                    .on_click(cx.listener(|s, _, w, cx| s.file_action(FileAction::Save(true), w, cx)))
                    .child(button_content(LucideIcon::FileCheck, "Flatten PDF", outline_fg)),
            );

        let options = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .px_3()
            .py(px(6.))
            .border_b_1()
            .border_color(theme.colors.border)
            .bg(theme.colors.muted.opacity(0.45))
            .flex_none()
            .child(
                Button::new("undo")
                    .variant(ButtonVariant::Ghost)
                    .size(ButtonSize::Xs)
                    .aria_label("撤销")
                    .disabled(!ready || self.undo.is_empty())
                    .on_click(cx.listener(|s, _, w, cx| s.history(false, w, cx)))
                    .child(button_content(LucideIcon::Undo2, "撤销", ghost_fg)),
            )
            .child(
                Button::new("redo")
                    .variant(ButtonVariant::Ghost)
                    .size(ButtonSize::Xs)
                    .aria_label("重做")
                    .disabled(!ready || self.redo.is_empty())
                    .on_click(cx.listener(|s, _, w, cx| s.history(true, w, cx)))
                    .child(button_content(LucideIcon::Redo2, "重做", ghost_fg)),
            )
            .child(
                Button::new("delete-row")
                    .variant(ButtonVariant::Ghost)
                    .size(ButtonSize::Xs)
                    .aria_label("删除选中行")
                    .disabled(!ready || self.selected.is_none())
                    .on_click(cx.listener(|s, _, w, cx| s.delete(w, cx)))
                    .child(button_content(
                        LucideIcon::Trash2,
                        "删除",
                        if self.selected.is_some() && ready { theme.colors.destructive } else { ghost_fg },
                    )),
            )
            .child(Separator::new("sep-opts").vertical().h(px(16.)))
            .child(
                Toggle::new("group")
                    .variant(ToggleVariant::Outline)
                    .size(ToggleSize::Sm)
                    .aria_label("域色分组")
                    .pressed(self.content.by_form)
                    .disabled(!ready)
                    .h(px(24.))
                    .px(px(8.))
                    .text_size(px(12.))
                    .on_change(cx.listener(|s, pressed, _, cx| {
                        if !s.content.rows.is_empty() { s.record(); }
                        s.content.by_form = *pressed;
                        s.restyle();
                        cx.notify();
                    }))
                    .child(button_content(
                        LucideIcon::Palette,
                        if self.content.by_form { "域色：按表单" } else { "域色：按页" },
                        if self.content.by_form { theme.colors.accent_foreground } else { theme.colors.muted_foreground },
                    )),
            )
            .child(
                Toggle::new("lang")
                    .variant(ToggleVariant::Outline)
                    .size(ToggleSize::Sm)
                    .aria_label("标签语言")
                    .pressed(self.content.chinese)
                    .disabled(!ready)
                    .h(px(24.))
                    .px(px(8.))
                    .text_size(px(12.))
                    .on_change(cx.listener(|s, _, w, cx| s.toggle_language(w, cx)))
                    .child(button_content(
                        LucideIcon::Languages,
                        if self.content.chinese { "标签：中文" } else { "标签：英文" },
                        if self.content.chinese { theme.colors.accent_foreground } else { theme.colors.muted_foreground },
                    )),
            )
            .child(Separator::new("sep-domain").vertical().h(px(16.)))
            .child(domain_position_control(&self.domain_inputs, &theme, ready, cx))
            .child(div().flex_1())
            .child(
                Badge::new(format!("{} 条注释", self.content.rows.len()))
                    .variant(BadgeVariant::Outline),
            );

        let (state_label, state_variant) = if self.busy {
            ("处理中", BadgeVariant::Secondary)
        } else if has_project {
            if self.dirty(cx) {
                ("待同步", BadgeVariant::Secondary)
            } else {
                ("已同步", BadgeVariant::Outline)
            }
        } else if self.dirty(cx) {
            ("未保存", BadgeVariant::Destructive)
        } else {
            ("就绪", BadgeVariant::Outline)
        };
        let footer = div()
            .flex()
            .items_center()
            .gap_3()
            .h(px(30.))
            .flex_none()
            .px_3()
            .border_t_1()
            .border_color(theme.colors.border)
            .bg(theme.colors.card)
            .text_size(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(if self.error { theme.colors.destructive } else { theme.colors.muted_foreground })
                    .child(self.status.clone()),
            )
            .child(Badge::new(state_label).variant(state_variant));

        let (
            confirm_title,
            confirm_detail,
            confirm_label,
            confirm_destructive,
            confirm_secondary_label,
            confirm_secondary_destructive,
        ) = self.confirm_prompt.as_ref().map_or_else(
            || (SharedString::default(), SharedString::default(), SharedString::default(), false, None, false),
            |p| (
                p.title.clone(),
                p.detail.clone(),
                p.confirm_label.clone(),
                p.destructive,
                p.secondary_label.clone(),
                p.secondary_destructive,
            ),
        );
        let confirm_ok_entity = cx.weak_entity();
        let confirm_secondary_entity = cx.weak_entity();
        let confirm_secondary_handle = self.confirm_handle.clone();
        let confirm_cancel_entity = cx.weak_entity();
        let confirm_dialog = alert_dialog_with(
            "workspace.confirm",
            &self.confirm_handle,
            move |_w, cx| {
                let theme = UiTheme::read(cx).clone();
                let icon_bg = if confirm_destructive {
                    theme.control().destructive_background
                } else {
                    theme.colors.muted
                };
                let icon_fg = if confirm_destructive {
                    theme.colors.destructive
                } else {
                    theme.colors.foreground
                };
                let mut footer = dialog_footer(cx)
                    .child(alert_dialog_cancel("workspace.confirm.cancel").label("取消"));
                if let Some(sec_label) = confirm_secondary_label.clone() {
                    let weak = confirm_secondary_entity.clone();
                    let handle = confirm_secondary_handle.clone();
                    footer = footer.child(
                        Button::new("workspace.confirm.secondary")
                            .variant(if confirm_secondary_destructive {
                                ButtonVariant::Destructive
                            } else {
                                ButtonVariant::Outline
                            })
                            .label(sec_label)
                            .on_click(move |_, w, cx| {
                                handle.close(w, cx);
                                let action = weak
                                    .update(cx, |this, cx| {
                                        this.busy = false;
                                        let action = this
                                            .confirm_prompt
                                            .take()
                                            .and_then(|mut p| p.on_secondary.take());
                                        cx.notify();
                                        action
                                    })
                                    .ok()
                                    .flatten();
                                if let Some(action) = action {
                                    let weak = weak.clone();
                                    w.defer(cx, move |w, cx| {
                                        let _ = weak.update(cx, |this, cx| action(this, w, cx));
                                    });
                                }
                            }),
                    );
                }
                footer = footer.child(
                    alert_dialog_action("workspace.confirm.ok")
                        .variant(if confirm_destructive {
                            ButtonVariant::Destructive
                        } else {
                            ButtonVariant::Default
                        })
                        .label(confirm_label),
                );
                div()
                    .w_full()
                    .flex()
                    .justify_center()
                    .px(px(20.))
                    .pt(px(14.))
                    .pb(px(28.))
                    .child(
                        dialog_popup("workspace.confirm.popup", confirm_title.clone(), cx)
                            .child(
                                dialog_header(cx).child(
                                    div()
                                        .flex()
                                        .items_start()
                                        .gap(theme.space(3.))
                                        .child(
                                            div()
                                                .flex_none()
                                                .size(theme.space(9.))
                                                .rounded(theme.radius.lg)
                                                .bg(icon_bg)
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .child(icon_svg(LucideIcon::TriangleAlert, 18., icon_fg)),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .flex()
                                                .flex_col()
                                                .gap(theme.space(1.5))
                                                .child(dialog_title("workspace.confirm.title", cx).child(confirm_title))
                                                .child(dialog_description("workspace.confirm.desc", cx).child(confirm_detail)),
                                        ),
                                ),
                            )
                            .child(footer),
                    )
            },
            w,
            cx,
        )
        .on_ok(move |_, w, cx| {
            let weak = confirm_ok_entity.clone();
            let action = confirm_ok_entity
                .update(cx, |this, cx| {
                    this.busy = false;
                    let action = this.confirm_prompt.take().and_then(|mut p| p.on_confirm.take());
                    cx.notify();
                    action
                })
                .ok()
                .flatten();
            if let Some(action) = action {
                w.defer(cx, move |w, cx| {
                    let _ = weak.update(cx, |this, cx| action(this, w, cx));
                });
            }
            true
        })
        .on_cancel(move |_, _, cx| {
            let _ = confirm_cancel_entity.update(cx, |this, cx| {
                this.busy = false;
                this.confirm_prompt = None;
                cx.notify();
            });
            true
        });

        let proj_list = self.projects.clone();
        let proj_active_id = self.active_project.as_ref().map(|p| p.id.clone());
        let proj_name_input = self.project_name_input.clone();
        let proj_rename_input = self.rename_input.clone();
        let proj_rename_target = self.rename_target.clone();
        let proj_new_pdf = self.new_project_pdf.as_deref().map(filename);
        let proj_new_spec = self.new_project_spec.as_deref().map(filename);
        let proj_error = self.project_error.clone();
        let proj_save_on_close = self.save_workspace_on_close;
        let proj_cur_pdf_label = self
            .pdf_name
            .clone()
            .or_else(|| self.path.as_deref().map(filename))
            .unwrap_or_else(|| "无 PDF".to_owned());
        let proj_cur_row_count = self.content.rows.len();
        let proj_db_path = self.project_db_path.clone();
        let proj_db_label = proj_db_path
            .as_deref()
            .map(filename)
            .unwrap_or_else(|| PROJECT_DB_FILENAME.to_owned());
        let proj_db_dir = proj_db_path
            .as_deref()
            .and_then(Path::parent)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| "未初始化".to_owned());
        let proj_db_size = proj_db_path.as_deref().map_or(0, db_file_size);
        let proj_db_is_custom = proj_db_path.as_deref().is_some_and(is_custom_data_dir);
        let proj_handle_close = self.project_dialog_handle.clone();
        let proj_weak = cx.weak_entity();
        let proj_close_weak = cx.weak_entity();
        let proj_cancel_weak = cx.weak_entity();
        let project_dialog = dialog_with(
            "workspace.projects",
            &self.project_dialog_handle,
            move |_w, cx| {
                let theme = UiTheme::read(cx).clone();
                let outline_fg = btn_fg(&theme, ButtonVariant::Outline);
                let primary_fg = btn_fg(&theme, ButtonVariant::Default);
                let ghost_fg = btn_fg(&theme, ButtonVariant::Ghost);
                let w_pick_pdf = proj_weak.clone();
                let w_clear_pdf = proj_weak.clone();
                let w_pick_spec = proj_weak.clone();
                let w_clear_spec = proj_weak.clone();
                let w_create = proj_weak.clone();
                let w_change_dir = proj_weak.clone();
                let w_open_dir = proj_weak.clone();
                let w_reset_dir = proj_weak.clone();

                let storage_card = div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .px(px(12.))
                    .py(px(10.))
                    .rounded(theme.radius.lg)
                    .border_1()
                    .border_color(theme.colors.border)
                    .bg(theme.colors.card)
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(6.))
                            .child(icon_svg(LucideIcon::HardDrive, 13., theme.colors.muted_foreground))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child("数据存储位置"),
                            )
                            .child(
                                Badge::new(if proj_db_is_custom { "自定义" } else { "默认" })
                                    .variant(if proj_db_is_custom {
                                        BadgeVariant::Secondary
                                    } else {
                                        BadgeVariant::Outline
                                    }),
                            )
                            .child(
                                Badge::new(format_bytes(proj_db_size))
                                    .variant(BadgeVariant::Outline),
                            )
                            .child(div().flex_1())
                            .child(
                                Button::new("proj-storage-change")
                                    .variant(ButtonVariant::Outline)
                                    .size(ButtonSize::Xs)
                                    .aria_label("更改存储位置")
                                    .on_click(move |_, w, cx| {
                                        let _ = w_change_dir.update(cx, |this, cx| {
                                            this.pick_project_storage_dir(w, cx);
                                        });
                                    })
                                    .child(button_content(LucideIcon::FolderInput, "更改位置", outline_fg)),
                            )
                            .child(
                                Button::new("proj-storage-open")
                                    .variant(ButtonVariant::Ghost)
                                    .size(ButtonSize::Xs)
                                    .aria_label("打开存储目录")
                                    .on_click(move |_, _, cx| {
                                        let _ = w_open_dir.update(cx, |this, cx| {
                                            this.open_storage_dir_in_explorer(cx);
                                        });
                                    })
                                    .child(button_content(LucideIcon::ExternalLink, "打开目录", ghost_fg)),
                            )
                            .when(proj_db_is_custom, |d| {
                                d.child(
                                    Button::new("proj-storage-reset")
                                        .variant(ButtonVariant::Ghost)
                                        .size(ButtonSize::Xs)
                                        .aria_label("恢复默认存储位置")
                                        .on_click(move |_, w, cx| {
                                            let _ = w_reset_dir.update(cx, |this, cx| {
                                                this.reset_project_storage_dir(w, cx);
                                            });
                                        })
                                        .child(button_content(LucideIcon::RotateCcw, "恢复默认", ghost_fg)),
                                )
                            }),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.))
                            .text_color(theme.colors.muted_foreground)
                            .child(proj_db_dir),
                    );

                let pdf_label = proj_new_pdf
                    .clone()
                    .unwrap_or_else(|| "选择 PDF（可选）".to_owned());
                let spec_label = proj_new_spec
                    .clone()
                    .unwrap_or_else(|| "选择 Spec（可选）".to_owned());

                let mut create_card = div()
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .p(px(12.))
                    .rounded(theme.radius.lg)
                    .border_1()
                    .border_color(if proj_save_on_close {
                        theme.colors.foreground.opacity(0.45)
                    } else {
                        theme.colors.border
                    })
                    .bg(if proj_save_on_close {
                        theme.colors.accent.opacity(0.35)
                    } else {
                        theme.colors.muted.opacity(0.35)
                    });
                if proj_save_on_close {
                    create_card = create_card.child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .flex_none()
                                            .child(Badge::new("保存当前工作台").variant(BadgeVariant::Default)),
                                    )
                                    .child(
                                        div()
                                            .min_w_0()
                                            .flex_1()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.))
                                            .px(px(8.))
                                            .py(px(2.))
                                            .rounded(px(9999.))
                                            .bg(theme.colors.secondary)
                                            .text_color(theme.colors.secondary_foreground)
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .overflow_hidden()
                                            .child(icon_svg(
                                                LucideIcon::FileText,
                                                12.,
                                                theme.colors.secondary_foreground,
                                            ))
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .flex_1()
                                                    .truncate()
                                                    .child(proj_cur_pdf_label),
                                            ),
                                    )
                                    .child(
                                        div().flex_none().child(
                                            Badge::new(format!("{proj_cur_row_count} 行 Spec"))
                                                .variant(BadgeVariant::Outline)
                                                .icon(LucideIcon::FileSpreadsheet),
                                        ),
                                    ),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .text_size(px(12.))
                                    .text_color(theme.colors.muted_foreground)
                                    .child("输入项目号后将把当前 PDF 与 Spec 保存到数据库并关闭程序。"),
                            ),
                    );
                }
                create_card = create_card.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Input::new(&proj_name_input)),
                        )
                        .child(
                            Button::new("proj-create-submit")
                                .variant(ButtonVariant::Default)
                                .size(ButtonSize::Sm)
                                .aria_label(if proj_save_on_close { "保存项目并关闭" } else { "创建并打开项目" })
                                .on_click(move |_, w, cx| {
                                    let _ = w_create.update(cx, |this, cx| {
                                        this.create_and_open_project(w, cx);
                                    });
                                })
                                .child(button_content(
                                    if proj_save_on_close { LucideIcon::Save } else { LucideIcon::Plus },
                                    if proj_save_on_close { "保存并关闭" } else { "创建并打开" },
                                    primary_fg,
                                )),
                        ),
                );
                if !proj_save_on_close {
                    create_card = create_card.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                Button::new("proj-pick-pdf")
                                    .variant(ButtonVariant::Outline)
                                    .size(ButtonSize::Xs)
                                    .aria_label("选择项目 PDF")
                                    .on_click(move |_, w, cx| {
                                        let _ = w_pick_pdf.update(cx, |this, cx| {
                                            this.pick_new_project_file(true, w, cx);
                                        });
                                    })
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.))
                                            .max_w(px(210.))
                                            .overflow_hidden()
                                            .child(icon_svg(LucideIcon::FileText, 13., outline_fg))
                                            .child(div().truncate().child(pdf_label)),
                                    ),
                            )
                            .when(proj_new_pdf.is_some(), |d| {
                                d.child(
                                    Button::new("proj-clear-pdf")
                                        .variant(ButtonVariant::Ghost)
                                        .size(ButtonSize::IconXs)
                                        .aria_label("清除已选 PDF")
                                        .on_click(move |_, _, cx| {
                                            let _ = w_clear_pdf.update(cx, |this, cx| {
                                                this.new_project_pdf = None;
                                                cx.notify();
                                            });
                                        })
                                        .child(icon_svg(LucideIcon::X, 12., ghost_fg)),
                                )
                            })
                            .child(
                                Button::new("proj-pick-spec")
                                    .variant(ButtonVariant::Outline)
                                    .size(ButtonSize::Xs)
                                    .aria_label("选择项目 Spec")
                                    .on_click(move |_, w, cx| {
                                        let _ = w_pick_spec.update(cx, |this, cx| {
                                            this.pick_new_project_file(false, w, cx);
                                        });
                                    })
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.))
                                            .max_w(px(210.))
                                            .overflow_hidden()
                                            .child(icon_svg(LucideIcon::FileSpreadsheet, 13., outline_fg))
                                            .child(div().truncate().child(spec_label)),
                                    ),
                            )
                            .when(proj_new_spec.is_some(), |d| {
                                d.child(
                                    Button::new("proj-clear-spec")
                                        .variant(ButtonVariant::Ghost)
                                        .size(ButtonSize::IconXs)
                                        .aria_label("清除已选 Spec")
                                        .on_click(move |_, _, cx| {
                                            let _ = w_clear_spec.update(cx, |this, cx| {
                                                this.new_project_spec = None;
                                                cx.notify();
                                            });
                                        })
                                        .child(icon_svg(LucideIcon::X, 12., ghost_fg)),
                                )
                            }),
                    );
                }

                if let Some(err) = proj_error.clone() {
                    create_card = create_card.child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme.colors.destructive)
                            .child(err),
                    );
                }

                let list_area = if proj_list.is_empty() {
                    div()
                        .py(px(16.))
                        .child(
                            Empty::new()
                                .header(
                                    EmptyHeader::new()
                                        .media(
                                            EmptyMedia::new()
                                                .with_variant(EmptyMediaVariant::Icon)
                                                .child(icon_svg(LucideIcon::FolderKanban, 20., theme.colors.muted_foreground)),
                                        )
                                        .title(EmptyTitle::new().child("暂无项目"))
                                        .description(EmptyDescription::new().child("在上方输入名称并选择 PDF / Spec，数据将自动保存在本地 SQLite 中。")),
                                )
                                .content(EmptyContent::new()),
                        )
                        .into_any_element()
                } else {
                    let mut col = div()
                        .id("project-list-scroll")
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .max_h(px(250.))
                        .overflow_y_scroll();
                    for item in proj_list {
                        let id = item.id.clone();
                        let name = item.name.clone();
                        let is_active = proj_active_id.as_deref() == Some(id.as_str());
                        let is_renaming = proj_rename_target.as_deref() == Some(id.as_str());
                        let pdf_meta = item.pdf_name.as_deref().map_or_else(
                            || "未绑定 PDF".to_owned(),
                            |n| format!("{n} · {}", format_bytes(item.pdf_size)),
                        );
                        let spec_meta = match item.spec_name.as_deref() {
                            Some(n) => format!("{n} · {} 行", item.row_count),
                            None => format!("{} 行 Spec", item.row_count),
                        };

                        let w_open = proj_weak.clone();
                        let w_rename_start = proj_weak.clone();
                        let w_rename_ok = proj_weak.clone();
                        let w_rename_cancel = proj_weak.clone();
                        let w_delete = proj_weak.clone();
                        let id_open = id.clone();
                        let id_rename = id.clone();
                        let name_rename = name.clone();
                        let id_del = id.clone();
                        let name_del = name.clone();

                        let row = div()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .p(px(10.))
                            .rounded(theme.radius.lg)
                            .border_1()
                            .border_color(if is_active {
                                theme.colors.foreground.opacity(0.45)
                            } else {
                                theme.colors.border
                            })
                            .bg(if is_active {
                                theme.colors.accent.opacity(0.45)
                            } else {
                                theme.colors.card
                            })
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(if is_renaming {
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.))
                                            .child(div().flex_1().min_w_0().child(Input::new(&proj_rename_input)))
                                            .child(
                                                Button::new(SharedString::from(format!("proj-rename-ok-{id}")))
                                                    .variant(ButtonVariant::Default)
                                                    .size(ButtonSize::Xs)
                                                    .aria_label("确认重命名")
                                                    .on_click(move |_, w, cx| {
                                                        let _ = w_rename_ok.update(cx, |this, cx| {
                                                            this.commit_rename_project(w, cx);
                                                        });
                                                    })
                                                    .label("确定"),
                                            )
                                            .child(
                                                Button::new(SharedString::from(format!("proj-rename-cancel-{id}")))
                                                    .variant(ButtonVariant::Ghost)
                                                    .size(ButtonSize::Xs)
                                                    .aria_label("取消重命名")
                                                    .on_click(move |_, _, cx| {
                                                        let _ = w_rename_cancel.update(cx, |this, cx| {
                                                            this.rename_target = None;
                                                            this.project_error = None;
                                                            cx.notify();
                                                        });
                                                    })
                                                    .label("取消"),
                                            )
                                            .into_any_element()
                                    } else {
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.))
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .truncate()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_size(px(13.))
                                                    .child(name),
                                            )
                                            .when(is_active, |d| {
                                                d.child(Badge::new("当前").variant(BadgeVariant::Default))
                                            })
                                            .into_any_element()
                                    })
                                    .when(!is_renaming, |d| {
                                        d.child(
                                            Button::new(SharedString::from(format!("proj-open-{id}")))
                                                .variant(if is_active {
                                                    ButtonVariant::Secondary
                                                } else {
                                                    ButtonVariant::Outline
                                                })
                                                .size(ButtonSize::Xs)
                                                .aria_label("打开项目")
                                                .on_click(move |_, w, cx| {
                                                    let _ = w_open.update(cx, |this, cx| {
                                                        this.open_project_by_id(id_open.clone(), true, w, cx);
                                                    });
                                                })
                                                .label(if is_active { "重新加载" } else { "打开" }),
                                        )
                                        .child(
                                            Button::new(SharedString::from(format!("proj-rename-{id}")))
                                                .variant(ButtonVariant::Ghost)
                                                .size(ButtonSize::IconXs)
                                                .aria_label("重命名项目")
                                                .on_click(move |_, w, cx| {
                                                    let _ = w_rename_start.update(cx, |this, cx| {
                                                        this.start_rename_project(id_rename.clone(), name_rename.clone(), w, cx);
                                                    });
                                                })
                                                .child(icon_svg(LucideIcon::Pencil, 13., ghost_fg)),
                                        )
                                        .child(
                                            Button::new(SharedString::from(format!("proj-del-{id}")))
                                                .variant(ButtonVariant::Ghost)
                                                .size(ButtonSize::IconXs)
                                                .aria_label("删除项目")
                                                .on_click(move |_, w, cx| {
                                                    let _ = w_delete.update(cx, |this, cx| {
                                                        this.delete_project_by_id(id_del.clone(), name_del.clone(), w, cx);
                                                    });
                                                })
                                                .child(icon_svg(LucideIcon::Trash2, 13., theme.colors.destructive)),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(
                                        Badge::new(pdf_meta)
                                            .variant(if item.pdf_name.is_some() {
                                                BadgeVariant::Secondary
                                            } else {
                                                BadgeVariant::Outline
                                            })
                                            .icon(LucideIcon::FileText),
                                    )
                                    .child(
                                        Badge::new(spec_meta)
                                            .variant(BadgeVariant::Outline)
                                            .icon(LucideIcon::FileSpreadsheet),
                                    )
                                    .child(div().flex_1())
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(theme.colors.muted_foreground)
                                            .child(item.updated_at_text),
                                    ),
                            );
                        col = col.child(row);
                    }
                    col.into_any_element()
                };

                div()
                    .w_full()
                    .flex()
                    .justify_center()
                    .px(px(20.))
                    .pt(px(14.))
                    .pb(px(28.))
                    .child(
                        dialog_popup("workspace.projects.popup", "项目管理", cx)
                            .max_w(px(640.))
                            .child(dialog_close("workspace.projects.x", cx))
                            .child(
                                dialog_header(cx)
                                    .child(dialog_title("workspace.projects.title", cx).child("项目管理"))
                                    .child(
                                        dialog_description("workspace.projects.desc", cx)
                                            .child("每个项目绑定 1 个 PDF 与 1 份 Spec，自动存储在本地 SQLite 数据库中，关闭程序前自动同步 Spec 修改。"),
                                    ),
                            )
                            .child(storage_card)
                            .child(create_card)
                            .child(Separator::new("proj-list-sep"))
                            .child(list_area)
                            .child(
                                dialog_footer(cx)
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.))
                                            .text_size(px(11.))
                                            .text_color(theme.colors.muted_foreground)
                                            .child(icon_svg(LucideIcon::Database, 12., theme.colors.muted_foreground))
                                            .child(format!("SQLite · {proj_db_label}")),
                                    )
                                    .child(
                                        Button::new("workspace.projects.close")
                                            .variant(ButtonVariant::Outline)
                                            .label("关闭")
                                            .on_click(move |_, w, cx| {
                                                proj_handle_close.close(w, cx);
                                                let _ = proj_close_weak.update(cx, |this, cx| {
                                                    this.rename_target = None;
                                                    this.project_error = None;
                                                    this.save_workspace_on_close = false;
                                                    cx.notify();
                                                });
                                            }),
                                    ),
                            ),
                    )
            },
            w,
            cx,
        )
        .on_cancel(move |_, _, cx| {
            let _ = proj_cancel_weak.update(cx, |this, cx| {
                this.rename_target = None;
                this.project_error = None;
                this.save_workspace_on_close = false;
                cx.notify();
            });
            true
        });

        div()
            .id("workspace")
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.colors.background)
            .text_color(theme.colors.foreground)
            .text_size(px(13.))
            .font_family(theme.fonts.body.clone())
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(|s, _, w, cx| s.pointer_up(w, cx)))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|s, _, w, cx| s.pointer_up(w, cx)))
            .child(title_bar)
            .child(toolbar)
            .child(options)
            .child(self.dock_area(w, cx))
            .child(footer)
            .child(project_dialog)
            .child(confirm_dialog)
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
        let content = self.workspace.update(cx, |ws, cx| ws.render_floating_pane(dock, window, cx));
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

#[cfg(test)]
mod tests {
    use super::{GUTTER, PAGE_GAP, anchored_scroll_offset, dominant_page, page_layout, visible_page_range};
    use crate::model::{BASE_SCALE, Page};
    use gpui_kit::{point, px, size};

    fn test_page(width: f64, height: f64) -> Page {
        Page {
            width,
            height,
            origin: [0., 0.],
            right: [width, 0.],
            bottom: [0., height],
        }
    }

    #[test]
    fn page_layout_stacks_mixed_sizes() {
        let pages = vec![test_page(400., 600.), test_page(600., 400.), test_page(500., 500.)];
        let (slots, cw, ch) = page_layout(&pages, 1.0);
        let s = BASE_SCALE as f32;
        assert_eq!(slots.len(), 3);
        assert!((slots[0].top - GUTTER).abs() < 1e-3);
        assert!((slots[0].width - 400. * s).abs() < 1e-2);
        assert!((slots[0].height - 600. * s).abs() < 1e-2);
        assert!((slots[1].top - (slots[0].top + slots[0].height + PAGE_GAP)).abs() < 1e-3);
        assert!((slots[2].top - (slots[1].top + slots[1].height + PAGE_GAP)).abs() < 1e-3);
        assert!((cw - (600. * s + 2. * GUTTER)).abs() < 1e-2);
        assert!((ch - (slots[2].top + slots[2].height + GUTTER)).abs() < 1e-2);
    }

    #[test]
    fn visible_and_dominant_page_follow_scroll() {
        let pages = vec![test_page(400., 600.), test_page(400., 600.), test_page(400., 600.)];
        let (slots, _, _) = page_layout(&pages, 1.0);
        let p0_end = slots[0].top + slots[0].height;
        assert_eq!(dominant_page(&slots, 0., 500., 0), 0);
        assert_eq!(dominant_page(&slots, slots[1].top + 10., slots[1].top + 400., 0), 1);
        assert_eq!(visible_page_range(&slots, 0., p0_end - 50., 0., 0), 0..1);
        assert_eq!(visible_page_range(&slots, slots[1].top - 20., slots[1].top + 50., 0., 0), 0..2);
        assert_eq!(visible_page_range(&slots, slots[1].top + 10., slots[1].top + 50., 0., 0), 1..2);
        assert_eq!(visible_page_range(&slots, 0., 0., 0., 1), 1..3);
    }

    #[test]
    fn anchored_zoom_keeps_cursor_on_same_page_point() {
        let pages = vec![test_page(500., 700.), test_page(500., 700.), test_page(500., 700.)];
        let viewport = size(px(800.), px(600.));
        let (old_slots, old_cw, _) = page_layout(&pages, 1.0);
        let anchor_local = point(px(420.), px(310.));
        // Position scroll so page 1 is centered under the cursor.
        let old_offset = point(
            px(-((old_cw.max(800.) - 800.) * 0.5)),
            px(-(old_slots[1].top + old_slots[1].height * 0.4 - 310.)),
        );
        let old_cx = -f32::from(old_offset.x) + f32::from(anchor_local.x);
        let old_cy = -f32::from(old_offset.y) + f32::from(anchor_local.y);
        let old_left = (800.0_f32.max(old_cw) - old_slots[1].width) * 0.5;
        let old_fx = (old_cx - old_left) / old_slots[1].width;
        let old_fy = (old_cy - old_slots[1].top) / old_slots[1].height;

        let new_offset = anchored_scroll_offset(&pages, 1.0, 2.0, viewport, old_offset, anchor_local);
        let (new_slots, new_cw, _) = page_layout(&pages, 2.0);
        let new_cx = -f32::from(new_offset.x) + f32::from(anchor_local.x);
        let new_cy = -f32::from(new_offset.y) + f32::from(anchor_local.y);
        let new_left = (800.0_f32.max(new_cw) - new_slots[1].width) * 0.5;
        let new_fx = (new_cx - new_left) / new_slots[1].width;
        let new_fy = (new_cy - new_slots[1].top) / new_slots[1].height;

        assert!((old_fx - new_fx).abs() < 1e-3, "fx drifted: {old_fx} vs {new_fx}");
        assert!((old_fy - new_fy).abs() < 1e-3, "fy drifted: {old_fy} vs {new_fy}");
    }

    #[test]
    fn virtual_spacers_preserve_total_content_height() {
        let pages = vec![
            test_page(400., 600.),
            test_page(500., 500.),
            test_page(450., 700.),
            test_page(400., 600.),
            test_page(400., 600.),
        ];
        let (slots, _, content_h) = page_layout(&pages, 1.0);
        let range = 2..4;
        let top_h = (slots[range.start].top - GUTTER - PAGE_GAP).max(0.0);
        let last_vis = slots[range.end - 1];
        let bottom_h = (content_h - GUTTER - (last_vis.top + last_vis.height) - PAGE_GAP).max(0.0);
        let vis_h: f32 = range.clone().map(|i| slots[i].height).sum();
        let gaps_h = PAGE_GAP * (range.len() + 1) as f32; // top spacer gap + inner gaps + bottom spacer gap
        let reconstructed = GUTTER + top_h + vis_h + gaps_h + bottom_h + GUTTER;
        assert!((reconstructed - content_h).abs() < 1e-2, "{reconstructed} vs {content_h}");
    }
}
