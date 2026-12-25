//! Main workspace entity orchestrating PDF viewing, annotation grid, project
//! persistence, dock layout, and GitHub Releases auto-update.

mod dialogs;
mod dock_host;
mod pdf_viewer;
mod projects;
mod updater_ui;
mod worker;

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, Mutex},
};

use gpui_icons::LucideIcon;
use gpui_kit::{prelude::*, *};
use gpuicn::{
    badge::{Badge, BadgeVariant},
    button::{Button, ButtonSize, ButtonVariant},
    dialog::DialogHandle,
    input::{InputEvent, InputState},
    select::{Select, SelectEvent, SelectItem, SelectState},
    separator::Separator,
    theme::{Appearance, ThemeMode, UiTheme},
    title_bar::TitleBar,
    toggle::{Toggle, ToggleSize, ToggleVariant},
};
use rfd::AsyncFileDialog;

use crate::{
    datagrid::{self, GridEvent, GridView},
    dock::{DockLayout, DockState},
    engine::{
        Opened,
        project::{ProjectStore, ProjectSummary, db_file_size, is_custom_data_dir},
        updater::{self, CURRENT_VERSION, UpdateProgress},
    },
    model::{self, Annotation, BASE_SCALE, Coord, Page, Row},
    settings::{self, UpdateSettings},
};

use dialogs::{ConfirmPrompt, app_logo, btn_fg, button_content, filename, icon_svg};
use dock_host::{DockId, FloatingWindow, HeaderDrag, SplitDrag};
use pdf_viewer::{Drag, PageSlot, RenderKey, ScrubDrag, domain_position_control};
use updater_ui::UpdateState;
use worker::{SharedWorker, work};

pub(super) const DATABASES: [&str; 5] = ["Rave", "VieDoc", "AuroraPrime", "Taimei", "Clinflash"];

#[derive(Clone, Default)]
pub(super) struct Content {
    pub rows: Vec<Row>,
    pub annotations: HashMap<String, Annotation>,
    pub revision: u64,
    pub by_form: bool,
    pub chinese: bool,
}

#[derive(Clone, Copy)]
pub(super) enum FileAction {
    Open,
    Import,
    Export,
    Save(bool),
}

pub struct Workspace {
    worker: SharedWorker,
    path: Option<PathBuf>,
    pdf_name: Option<String>,
    spec_name: Option<String>,
    save_workspace_on_close: bool,
    project_store: Option<Arc<Mutex<ProjectStore>>>,
    project_db_path: Option<PathBuf>,
    project_db_size: u64,
    project_db_is_custom: bool,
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
    annots_by_page: HashMap<usize, Vec<usize>>,
    labels_by_page: HashMap<usize, Vec<usize>>,
    selected: Option<usize>,
    grid: Entity<GridView>,
    page_scroll: ScrollHandle,
    page_bounds: Rc<RefCell<HashMap<usize, Bounds<Pixels>>>>,
    cached_page_layout: RefCell<(u64, u64, Vec<PageSlot>, f32, f32)>,
    last_scroll_y: Pixels,
    zoom_render_seq: u64,
    zoom_debouncing: bool,
    drag: Option<Drag>,
    cache: VecDeque<(RenderKey, Arc<RenderImage>, usize)>,
    loading: Option<RenderKey>,
    render_errors: HashMap<RenderKey, String>,
    busy: bool,
    status: String,
    error: bool,
    docks: [DockState; 2],
    dock_area: Rc<Cell<Bounds<Pixels>>>,
    dock_split: Option<SplitDrag>,
    dock_drag: Option<HeaderDrag>,
    split_hover: [bool; 2],
    main_bounds: Bounds<Pixels>,
    floating: Vec<FloatingWindow>,
    pending_floating: [bool; 2],
    confirm_handle: DialogHandle,
    confirm_prompt: Option<ConfirmPrompt>,
    update_dialog_handle: DialogHandle,
    update_settings: UpdateSettings,
    update_state: UpdateState,
    update_progress: Option<Arc<UpdateProgress>>,
    update_notes_scroll: ScrollHandle,
    suggest_task: Option<Task<()>>,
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
        let domain_offsets = settings::load_domain_offsets();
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
                    if this.database != index {
                        this.database = index;
                        this.advance_revision();
                        cx.notify();
                    }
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
        let (saved_panel, saved_pdf) = settings::load_saved();
        let update_settings = settings::load_update_settings();
        cx.background_executor()
            .spawn(async {
                updater::cleanup_stale_staging_dirs();
            })
            .detach();
        if update_settings.auto_check {
            cx.spawn_in(w, async move |view, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(1500))
                    .await;
                let _ = view.update_in(cx, |this, w, cx| {
                    if matches!(this.update_state, UpdateState::Idle) {
                        this.check_for_updates(true, w, cx);
                    }
                });
            })
            .detach();
        }
        let project_db_size = project_db_path.as_deref().map_or(0, db_file_size);
        let project_db_is_custom = project_db_path.as_deref().is_some_and(is_custom_data_dir);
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
            worker: Default::default(),
            path: None,
            pdf_name: None,
            spec_name: None,
            save_workspace_on_close: false,
            project_store,
            project_db_path,
            project_db_size,
            project_db_is_custom,
            projects,
            active_project: None,
            project_dialog_handle: DialogHandle::new(false),
            project_name_input,
            new_project_pdf: None,
            new_project_spec: None,
            rename_target: None,
            rename_input,
            project_error: None,
            pages: vec![],
            document: 0,
            page: 0,
            page_input,
            domain_offsets,
            domain_inputs,
            scrub: None,
            zoom: 1.,
            database: 0,
            database_select,
            edit_pdf: true,
            content: Content::default(),
            undo: VecDeque::new(),
            redo: vec![],
            sequence: 0,
            saved: 0,
            colors: HashMap::new(),
            labels: vec![],
            annots_by_page: HashMap::new(),
            labels_by_page: HashMap::new(),
            selected: None,
            grid,
            page_scroll: ScrollHandle::new(),
            page_bounds: Rc::new(RefCell::new(HashMap::new())),
            cached_page_layout: RefCell::new((u64::MAX, 0, Vec::new(), 0., 0.)),
            last_scroll_y: px(0.),
            zoom_render_seq: 0,
            zoom_debouncing: false,
            drag: None,
            cache: VecDeque::new(),
            loading: None,
            render_errors: HashMap::new(),
            busy: false,
            status: init_status,
            error: init_error,
            docks,
            dock_area: Rc::new(Cell::new(Bounds::default())),
            dock_split: None,
            dock_drag: None,
            split_hover: [false; 2],
            main_bounds: w.bounds(),
            floating: vec![],
            pending_floating: [false; 2],
            confirm_handle: DialogHandle::new(false),
            confirm_prompt: None,
            update_dialog_handle: DialogHandle::new(false),
            update_settings,
            update_state: UpdateState::Idle,
            update_progress: None,
            update_notes_scroll: ScrollHandle::new(),
            suggest_task: None,
            _subs: subs,
        }
    }

    pub(super) fn set_busy(&mut self, busy: bool, cx: &mut Context<Self>) {
        if self.busy == busy {
            return;
        }
        self.busy = busy;
        self.grid.update(cx, |g, cx| g.set_read_only(busy, cx));
    }

    pub(super) fn message(&mut self, text: impl Into<String>, error: bool, cx: &mut Context<Self>) {
        self.status = text.into();
        self.error = error;
        cx.notify();
    }

    pub(super) fn dirty(&self, _cx: &App) -> bool {
        self.content.revision != self.saved || self.drag.as_ref().is_some_and(|d| d.original != d.candidate)
    }

    fn confirm_close(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.confirm_prompt.is_some()
            || self.project_dialog_handle.is_open()
            || self.update_dialog_handle.is_open()
        {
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

    pub(super) fn shutdown_docks(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.save_dock_settings();
        self.close_all_floating(w, cx);
    }

    pub(super) fn restyle(&mut self) {
        (self.colors, self.labels) = model::domain_styles(
            &self.content.rows,
            &self.pages,
            self.content.by_form,
            self.content.chinese,
            self.domain_offsets,
        );
        self.annots_by_page.clear();
        for (idx, row) in self.content.rows.iter().enumerate() {
            if let Some(a) = self.content.annotations.get(&row.annotation_unique_id) {
                self.annots_by_page.entry(a.page_index).or_default().push(idx);
            }
        }
        self.labels_by_page.clear();
        for (idx, label) in self.labels.iter().enumerate() {
            self.labels_by_page.entry(label.page_index).or_default().push(idx);
        }
    }

    pub(super) fn reposition_domain_labels(&mut self) {
        let x_start = f64::from(self.domain_offsets[0]) / BASE_SCALE;
        let top = f64::from(self.domain_offsets[1]) / BASE_SCALE;
        for (page_idx, page) in self.pages.iter().enumerate() {
            let Some(idxs) = self.labels_by_page.get(&page_idx) else { continue; };
            let mut x = x_start;
            for &li in idxs {
                let Some(label) = self.labels.get_mut(li) else { continue; };
                let right = (page.width - x - model::DOMAIN_LABEL_RIGHT_MARGIN / BASE_SCALE).max(20.);
                let width = label.width.min(right).max(20.);
                let [px1, py1] = page.to_pdf([x, top]);
                let [px2, py2] = page.to_pdf([x + width, top + model::DOMAIN_LABEL_HEIGHT]);
                label.pdf_x = px1.min(px2);
                label.pdf_y = py1.min(py2);
                label.width = (px1 - px2).abs();
                label.height = (py1 - py2).abs();
                x += width + model::DOMAIN_LABEL_GAP / BASE_SCALE;
            }
        }
    }

    pub(super) fn hydrate(&mut self) {
        self.content.annotations = self
            .content
            .rows
            .iter()
            .filter_map(|r| r.to_annotation(self.pages.len(), self.content.chinese))
            .map(|a| (a.id.clone(), a))
            .collect();
        self.restyle();
    }

    pub(super) fn record(&mut self) {
        if self.undo.len() == 20 {
            self.undo.pop_front();
        }
        self.undo.push_back(self.content.clone());
        self.redo.clear();
        self.advance_revision();
    }

    pub(super) fn advance_revision(&mut self) {
        self.sequence += 1;
        self.content.revision = self.sequence;
    }

    fn history(&mut self, redo: bool, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let prior = if redo { self.redo.pop() } else { self.undo.pop_back() };
        if let Some(prior) = prior {
            let selected_id = self
                .selected
                .and_then(|i| self.content.rows.get(i))
                .map(|r| r.annotation_unique_id.clone());
            let current = std::mem::replace(&mut self.content, prior);
            if redo {
                self.undo.push_back(current);
            } else {
                self.redo.push(current);
            }
            self.restyle();
            self.push_grid_rows(w, cx);
            let target = selected_id
                .and_then(|id| self.content.rows.iter().position(|r| r.annotation_unique_id == id))
                .or_else(|| self.selected.filter(|&i| i < self.content.rows.len()));
            self.set_selected(target, w, cx);
            if let Some(index) = target {
                self.locate(index, w, cx);
            }
            self.message(if redo { "已重做。" } else { "已撤销。" }, false, cx);
        }
    }

    pub(super) fn set_selected(&mut self, index: Option<usize>, w: &mut Window, cx: &mut Context<Self>) {
        self.selected = index;
        self.push_grid_select(index, w, cx);
        cx.notify();
    }

    pub(super) fn select(&mut self, index: usize, locate: bool, w: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.busy || index >= self.content.rows.len() {
            return false;
        }
        if self.selected != Some(index) {
            self.set_selected(Some(index), w, cx);
        }
        if locate {
            self.locate(index, w, cx);
        }
        true
    }

    pub(super) fn new_row(&mut self, at: Option<(usize, Coord)>, w: &mut Window, cx: &mut Context<Self>) {
        let target_page = at.map_or(self.page, |(p, _)| p);
        let page = self.pages.get(target_page);
        let template = if let Some(page) = page {
            let at = at.map(|(_, c)| c).unwrap_or([page.width * 0.25, page.height * 0.25]);
            let [x, y] = page.to_pdf(at);
            let text = "[NOT SUBMITTED]";
            let width = model::text_width(text, 12., self.content.chinese, false);
            let height = model::annotation_height(1, self.content.chinese);
            let [pdf_x, pdf_y] = page.to_pdf([
                at[0] + if page.right[0] == page.origin[0] { height } else { width },
                at[1] + if page.right[0] == page.origin[0] { width } else { height },
            ]);
            let mut a = Annotation {
                pdf_x: x.min(pdf_x),
                pdf_y: y.min(pdf_y),
                page_index: target_page,
                width,
                height,
                text: text.into(),
                font_family: model::family(self.content.chinese).into(),
                ..Annotation::default()
            };
            page.clamp(&mut a);
            Some(a)
        } else {
            None
        };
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
        if at.is_none() {
            self.locate(i, w, cx);
        }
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
        if !self.content.rows.is_empty() {
            self.select(0, true, w, cx);
        }
    }

    pub(super) fn flush_pending_edits(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(rows) = self.grid.update(cx, |g, cx| g.flush_edit(w, cx)) {
            self.record();
            self.sync_rows_from_grid(rows, w, cx);
        }
        if self.drag.is_some() {
            self.finish_drag(w, cx);
        }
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
        for (_, image, _) in self.cache.drain(..) {
            cx.drop_image(image, Some(w));
        }
        self.render_errors.clear();
        self.page_bounds.borrow_mut().clear();
        self.cached_page_layout.borrow_mut().0 = u64::MAX;
        self.loading = None;
        self.zoom_debouncing = false;
        self.last_scroll_y = px(0.);
        if attach || (in_project && !self.content.rows.is_empty()) {
            self.hydrate();
            self.advance_revision();
        } else {
            self.content = Content {
                by_form: self.content.by_form,
                chinese: self.content.chinese,
                ..Content::default()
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
            let mut db_saved_ok = true;
            if in_project && !self.content.rows.is_empty() {
                let spec_label = format!("{name}（注释）");
                match self.save_active_project_spec_sync(Some(&spec_label)) {
                    Ok(_) => {
                        self.spec_name = Some(spec_label);
                    }
                    Err(err) => {
                        db_saved_ok = false;
                        self.message(format!("已打开 PDF，但保存注释到数据库失败：{err}"), true, cx);
                    }
                }
            }
            if db_saved_ok {
                self.saved = self.content.revision;
            }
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

    pub(super) fn file_action(&mut self, action: FileAction, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy { return; }
        self.flush_pending_edits(w, cx);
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
            self.confirm("替换当前内容？", "未保存的修改将丢失。", "继续", true, w, cx, move |s, w, cx| s.pick_file(action, w, cx));
        } else if !matches!(action, FileAction::Save(_)) || has_pdf {
            self.pick_file(action, w, cx);
        }
    }

    fn pick_file(&mut self, action: FileAction, w: &mut Window, cx: &mut Context<Self>) {
        self.set_busy(true, cx);
        let mut picker = AsyncFileDialog::new().set_parent(w);
        if let Some(dir) = self.path.as_deref().and_then(Path::parent) {
            picker = picker.set_directory(dir);
        }
        cx.notify();
        cx.spawn_in(w, async move |view, cx| {
            let file = match action {
                FileAction::Open => picker.set_title("打开 aCRF PDF").add_filter("PDF", &["pdf"]).pick_file().await,
                FileAction::Import => picker.set_title("导入注释 Spec").add_filter("Excel Spec", &["xlsx"]).pick_file().await,
                FileAction::Export => picker.set_title("导出注释 Spec").add_filter("Excel Spec", &["xlsx"]).set_file_name("acrf-annotations.xlsx").save_file().await,
                FileAction::Save(flatten) => picker
                    .set_title(if flatten { "另存 Flatten PDF" } else { "另存可编辑 PDF" })
                    .add_filter("PDF", &["pdf"])
                    .set_file_name(if flatten { "acrf_flatten.pdf" } else { "acrf_editable.pdf" })
                    .save_file()
                    .await,
            };
            let _ = view.update_in(cx, move |this, w, cx| match file {
                Some(file) => this.run_file(action, file.path().to_owned(), w, cx),
                None => {
                    this.set_busy(false, cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn run_file(&mut self, action: FileAction, mut path: PathBuf, w: &mut Window, cx: &mut Context<Self>) {
        enum ResultData {
            Open(Opened),
            Rows(Vec<Row>),
            Written,
        }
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
        self.message(
            match action {
                FileAction::Open => "正在加载 PDF…",
                FileAction::Import => "正在导入 Spec…",
                FileAction::Export => "正在导出 Spec…",
                FileAction::Save(_) => "正在写入 PDF…",
            },
            false,
            cx,
        );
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
                let mut rows = worker.run(|e| e.import(&target))?;
                model::normalize_rows(&mut rows);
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
        cx.spawn_in(w, async move |view, cx| {
            let result = task.await;
            let _ = view.update_in(cx, move |this, w, cx| {
                this.set_busy(false, cx);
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
                        if matches!(action, FileAction::Export)
                            || (matches!(action, FileAction::Save(false))
                                && this.content.rows.iter().all(|r| {
                                    this.content.annotations.contains_key(&r.annotation_unique_id)
                                        && r.form_name.is_none()
                                        && r.annotation_text_domain.is_empty()
                                        && r.var_name.is_empty()
                                        && r.text.is_empty()
                                        && r.kind.is_empty()
                                        && r.form_outline.is_empty()
                                }))
                        {
                            this.saved = this.content.revision;
                        }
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
        })
        .detach();
    }

    fn extract(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.pages.is_empty() { return; }
        if !self.content.rows.is_empty() && (self.dirty(cx) || self.active_project.is_some()) {
            self.confirm("开始 CRF 抽取？", "抽取成功且有结果时会替换当前表格及注释。", "开始抽取", false, w, cx, Self::run_extract);
        } else {
            self.run_extract(w, cx);
        }
    }

    fn run_extract(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.pages.is_empty() { return; }
        let database = DATABASES[self.database];
        self.set_busy(true, cx);
        self.message(format!("正在抽取 {database} CRF…"), false, cx);
        let task = work(self.worker.clone(), cx, move |worker| worker.run(|e| e.extract(database)));
        cx.spawn_in(w, async move |view, cx| {
            let result = task.await;
            let _ = view.update_in(cx, move |this, w, cx| {
                this.set_busy(false, cx);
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
        })
        .detach();
    }

    fn toggle_language(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.content.rows.is_empty() {
            self.record();
        } else {
            self.advance_revision();
        }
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
                if row.width == 0 {
                    a.width = model::text_width(&a.text, a.font_size, self.content.chinese, a.is_bold);
                }
            }
        }
        self.restyle();
        self.push_grid_rows(w, cx);
        self.set_selected(self.selected, w, cx);
    }

    pub(super) fn push_grid_rows(&self, w: &mut Window, cx: &mut Context<Self>) {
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

    pub(super) fn push_grid_reset(&self, w: &mut Window, cx: &mut Context<Self>) {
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
            GridEvent::Undo => self.history(false, w, cx),
            GridEvent::Redo => self.history(true, w, cx),
            GridEvent::Message { text, error } => self.message(text.clone(), *error, cx),
            GridEvent::Suggest { seq, context } => self.query_suggestions(*seq, context.clone(), w, cx),
        }
    }

    fn query_suggestions(&mut self, seq: u64, context: String, w: &mut Window, cx: &mut Context<Self>) {
        let grid = self.grid.clone();
        let delay = std::time::Duration::from_millis(if context.trim().is_empty() { 0 } else { 120 });
        self.suggest_task = Some(cx.spawn_in(w, async move |_view, cx| {
            cx.background_executor().timer(delay).await;
            let result = cx
                .background_executor()
                .spawn(async move { crate::engine::suggest::query(&context) })
                .await;
            let items: Vec<datagrid::SuggestionItem> = match result {
                Ok(list) => list
                    .into_iter()
                    .map(|item| datagrid::SuggestionItem { content: item.content, description: item.description })
                    .collect(),
                Err(_) => Vec::new(),
            };
            let _ = grid.update_in(cx, move |grid, _window, cx| grid.set_suggestions(seq, items, cx));
        }));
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
        let selected_id = self
            .selected
            .and_then(|i| self.content.rows.get(i))
            .map(|r| r.annotation_unique_id.clone());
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
                if prior.is_none_or(|p| p.width == row.width && (row.width != 0 || p.annotation_text == row.annotation_text)) {
                    next.width = original.width;
                }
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
        if self.docks[DockId::Pdf.index()].layout != DockLayout::Floating {
            self.sync_page_from_scroll(w, cx);
            self.ensure_render(w, cx);
        }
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

        let (update_badge_label, update_badge_variant, update_badge_icon) = match &self.update_state {
            UpdateState::Available(r) => (
                format!("更新 v{}", r.version),
                BadgeVariant::Default,
                LucideIcon::CircleArrowUp,
            ),
            UpdateState::ReadyToInstall { release, .. } => (
                format!("就绪 v{}", release.version),
                BadgeVariant::Default,
                LucideIcon::CircleArrowUp,
            ),
            UpdateState::Downloading { downloaded, total, .. } => {
                let pct = if *total > 0 {
                    ((*downloaded as f64 / *total as f64) * 100.0).clamp(0.0, 100.0) as u32
                } else {
                    0
                };
                (
                    format!("更新中 {pct}%"),
                    BadgeVariant::Secondary,
                    LucideIcon::CloudDownload,
                )
            }
            UpdateState::Checking { silent: false } => (
                "检查中…".to_owned(),
                BadgeVariant::Outline,
                LucideIcon::RefreshCw,
            ),
            _ => (
                format!("v{CURRENT_VERSION}"),
                BadgeVariant::Outline,
                LucideIcon::RefreshCw,
            ),
        };
        let title_bar = TitleBar::new()
            .page(true)
            .child(app_logo(16.))
            .child(div().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).child("aCRF · 注释工作台"))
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
                    .when(cfg!(target_os = "windows"), |d| d.occlude())
                    .child(
                        Button::new("titlebar-update")
                            .variant(ButtonVariant::Ghost)
                            .size(ButtonSize::Xs)
                            .aria_label("检查软件更新")
                            .on_click(cx.listener(|s, _, w, cx| s.open_update_dialog(w, cx)))
                            .child(
                                Badge::new(update_badge_label)
                                    .variant(update_badge_variant)
                                    .icon(update_badge_icon),
                            ),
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
                        if !s.content.rows.is_empty() {
                            s.record();
                        } else {
                            s.advance_revision();
                        }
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
            .child(Badge::new(format!("{} 条注释", self.content.rows.len())).variant(BadgeVariant::Outline));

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
            .child(self.dock_area(w, &theme, cx))
            .child(footer)
            .child(self.render_project_dialog(w, cx))
            .child(self.render_update_dialog(w, cx))
            .child(self.render_confirm_dialog(w, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::pdf_viewer::{GUTTER, PAGE_GAP, anchored_scroll_offset, dominant_page, page_layout, visible_page_range};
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
        let gaps_h = PAGE_GAP * (range.len() + 1) as f32;
        let reconstructed = GUTTER + top_h + vis_h + gaps_h + bottom_h + GUTTER;
        assert!((reconstructed - content_h).abs() < 1e-2, "{reconstructed} vs {content_h}");
    }
}
