//! Project manager CRUD, storage directory migration, and dialog rendering.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use gpui_icons::LucideIcon;
use gpui_kit::{prelude::*, *};
use gpuicn::{
    badge::{Badge, BadgeVariant},
    button::{Button, ButtonSize, ButtonVariant},
    dialog::{dialog_close, dialog_description, dialog_footer, dialog_header, dialog_popup, dialog_title, dialog_with},
    empty::{Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyMediaVariant, EmptyTitle},
    input::Input,
    separator::Separator,
    theme::UiTheme,
};
use rfd::AsyncFileDialog;

use crate::{
    engine::{
        Opened,
        project::{
            LoadedProject, PROJECT_DB_FILENAME, ProjectStore, ProjectSummary, db_file_size,
            default_project_data_dir, format_bytes, is_custom_data_dir, same_dir,
        },
    },
    model::{self, Row},
    settings,
};

use super::{
    Content, DATABASES, Workspace,
    dialogs::{btn_fg, button_content, filename, icon_svg},
};

impl Workspace {
    pub(super) fn refresh_project_db_meta(&mut self) {
        self.project_db_size = self.project_db_path.as_deref().map_or(0, db_file_size);
        self.project_db_is_custom = self
            .project_db_path
            .as_deref()
            .is_some_and(is_custom_data_dir);
    }

    pub(super) fn refresh_project_list(&mut self) {
        if let Some(store) = self.project_store.as_ref()
            && let Ok(guard) = store.lock()
            && let Ok(list) = guard.list_projects()
        {
            self.projects = list;
        }
        self.refresh_project_db_meta();
    }

    pub(super) fn save_active_project_spec_sync(&mut self, spec_name: Option<&str>) -> Result<Option<ProjectSummary>, String> {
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

    pub(super) fn save_active_project_manual(&mut self, w: &mut Window, cx: &mut Context<Self>) {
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

    pub(super) fn open_project_manager(&mut self, w: &mut Window, cx: &mut Context<Self>) {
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

    pub(super) fn open_project_manager_for_save_and_close(&mut self, w: &mut Window, cx: &mut Context<Self>) {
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
        if self.busy {
            return;
        }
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
        self.cached_page_layout.borrow_mut().0 = u64::MAX;
        self.loading = None;
        self.zoom_debouncing = false;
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
            annotations: std::collections::HashMap::new(),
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

    pub(super) fn open_project_by_id(&mut self, id: String, check_dirty: bool, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let is_reload = self.active_project.as_ref().is_some_and(|p| p.id == id);
        if is_reload {
            if check_dirty && self.dirty(cx) {
                self.confirm(
                    "重新加载当前项目？",
                    "当前未同步到数据库的修改将丢失。",
                    "重新加载",
                    true,
                    w,
                    cx,
                    move |this, w, cx| this.open_project_by_id(id, false, w, cx),
                );
                return;
            }
        } else if self.active_project.is_none() && check_dirty && self.dirty(cx) {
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
        if !is_reload {
            self.flush_pending_edits(w, cx);
            if self.active_project.is_some()
                && let Err(err) = self.save_active_project_spec_sync(None)
            {
                self.project_error = Some(format!("保存当前项目失败：{err}"));
                self.message(format!("保存当前项目失败：{err}"), true, cx);
                return;
            }
        }
        let worker = self.worker.clone();
        self.set_busy(true, cx);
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
                this.set_busy(false, cx);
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

    pub(super) fn create_and_open_project(&mut self, w: &mut Window, cx: &mut Context<Self>) {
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
        self.set_busy(true, cx);
        self.project_error = None;
        self.message(format!("正在创建项目「{name}」…"), false, cx);

        let task = cx.background_executor().spawn(async move {
            let (pdf_tuple, opened) = if let Some(path) = pdf_path {
                let bytes: Arc<[u8]> = std::fs::read(&path)
                    .map_err(|e| format!("无法读取 PDF 文件 {}：{e}", path.display()))?
                    .into();
                let pdf_name = filename(&path);
                let opened = {
                    let mut w_guard = worker.lock().map_err(|_| "无法访问文档引擎。".to_owned())?;
                    w_guard.open_arc(Arc::clone(&bytes))?
                };
                (Some((pdf_name, bytes)), Some(opened))
            } else {
                let mut w_guard = worker.lock().map_err(|_| "无法访问文档引擎。".to_owned())?;
                w_guard.clear();
                (None, None)
            };

            let spec_tuple = if let Some(path) = spec_path {
                let mut rows = crate::engine::excel::import(&path)?;
                model::normalize_rows(&mut rows);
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
                model::normalize_rows(&mut rows);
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
                let pdf_owned = pdf_tuple.map(|(n, b)| (n, b.to_vec()));
                let summary = s_guard.create_project(
                    &name,
                    pdf_owned,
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
                this.set_busy(false, cx);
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
        if self.busy {
            return;
        }
        self.rename_target = Some(id);
        self.project_error = None;
        let rename_input = self.rename_input.clone();
        rename_input.update(cx, |s, cx| {
            s.set_value(current_name, w, cx);
            s.focus(w, cx);
        });
        cx.notify();
    }

    pub(super) fn commit_rename_project(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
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
        self.set_busy(true, cx);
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
                this.set_busy(false, cx);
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
        self.loading = None;
        self.zoom_debouncing = false;
        self.cached_page_layout.borrow_mut().0 = u64::MAX;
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
        self.set_busy(true, cx);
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
            settings::save_project_data_dir(custom_dir.as_deref())?;
            Ok::<_, String>((new_store, target_db, list, migrated_active, loaded_opt))
        });

        cx.spawn_in(w, async move |view, cx| {
            let result = task.await;
            let _ = view.update_in(cx, move |this, w, cx| {
                this.set_busy(false, cx);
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
                        this.refresh_project_db_meta();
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

    pub(super) fn render_project_dialog(&self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let proj_open = self.project_dialog_handle.is_open();
        let proj_busy = self.busy;
        let proj_list = if proj_open { self.projects.clone() } else { Vec::new() };
        let proj_active_id = if proj_open {
            self.active_project.as_ref().map(|p| p.id.clone())
        } else {
            None
        };
        let proj_name_input = self.project_name_input.clone();
        let proj_rename_input = self.rename_input.clone();
        let proj_rename_target = if proj_open { self.rename_target.clone() } else { None };
        let proj_new_pdf = if proj_open { self.new_project_pdf.as_deref().map(filename) } else { None };
        let proj_new_spec = if proj_open { self.new_project_spec.as_deref().map(filename) } else { None };
        let proj_error = if proj_open { self.project_error.clone() } else { None };
        let proj_save_on_close = self.save_workspace_on_close;
        let proj_cur_pdf_label = if proj_open {
            self.pdf_name
                .clone()
                .or_else(|| self.path.as_deref().map(filename))
                .unwrap_or_else(|| "无 PDF".to_owned())
        } else {
            String::new()
        };
        let proj_cur_row_count = self.content.rows.len();
        let proj_db_path = if proj_open { self.project_db_path.clone() } else { None };
        let proj_db_label = proj_db_path
            .as_deref()
            .map(filename)
            .unwrap_or_else(|| PROJECT_DB_FILENAME.to_owned());
        let proj_db_dir = proj_db_path
            .as_deref()
            .and_then(Path::parent)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| "未初始化".to_owned());
        let proj_db_size = self.project_db_size;
        let proj_db_is_custom = self.project_db_is_custom;
        let proj_handle_close = self.project_dialog_handle.clone();
        let proj_weak = cx.weak_entity();
        let proj_close_weak = cx.weak_entity();
        let proj_cancel_weak = cx.weak_entity();

        dialog_with(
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
                            .child(div().text_size(px(12.)).font_weight(FontWeight::MEDIUM).child("数据存储位置"))
                            .child(
                                Badge::new(if proj_db_is_custom { "自定义" } else { "默认" })
                                    .variant(if proj_db_is_custom { BadgeVariant::Secondary } else { BadgeVariant::Outline }),
                            )
                            .child(Badge::new(format_bytes(proj_db_size)).variant(BadgeVariant::Outline))
                            .child(div().flex_1())
                            .child(
                                Button::new("proj-storage-change")
                                    .variant(ButtonVariant::Outline)
                                    .size(ButtonSize::Xs)
                                    .aria_label("更改存储位置")
                                    .disabled(proj_busy)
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
                                        .disabled(proj_busy)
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

                let pdf_label = proj_new_pdf.clone().unwrap_or_else(|| "选择 PDF（可选）".to_owned());
                let spec_label = proj_new_spec.clone().unwrap_or_else(|| "选择 Spec（可选）".to_owned());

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
                                    .child(div().flex_none().child(Badge::new("保存当前工作台").variant(BadgeVariant::Default)))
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
                                            .child(icon_svg(LucideIcon::FileText, 12., theme.colors.secondary_foreground))
                                            .child(div().min_w_0().flex_1().truncate().child(proj_cur_pdf_label)),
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
                        .child(div().flex_1().min_w_0().child(Input::new(&proj_name_input).disabled(proj_busy)))
                        .child(
                            Button::new("proj-create-submit")
                                .variant(ButtonVariant::Default)
                                .size(ButtonSize::Sm)
                                .aria_label(if proj_save_on_close { "保存项目并关闭" } else { "创建并打开项目" })
                                .disabled(proj_busy)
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
                                    .disabled(proj_busy)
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
                                        .disabled(proj_busy)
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
                                    .disabled(proj_busy)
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
                                        .disabled(proj_busy)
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
                                            .child(div().flex_1().min_w_0().child(Input::new(&proj_rename_input).disabled(proj_busy)))
                                            .child(
                                                Button::new(SharedString::from(format!("proj-rename-ok-{id}")))
                                                    .variant(ButtonVariant::Default)
                                                    .size(ButtonSize::Xs)
                                                    .aria_label("确认重命名")
                                                    .disabled(proj_busy)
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
                                            .when(is_active, |d| d.child(Badge::new("当前").variant(BadgeVariant::Default)))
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
                                                .disabled(proj_busy)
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
                                                .disabled(proj_busy)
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
                                                .disabled(proj_busy)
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
        })
    }
}
