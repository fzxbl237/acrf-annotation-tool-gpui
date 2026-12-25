//! GitHub Releases auto-update state machine and dialog UI.

use std::sync::{Arc, Mutex};

use gpui_icons::LucideIcon;
use gpui_kit::{prelude::*, *};
use gpuicn::{
    badge::{Badge, BadgeVariant},
    button::{Button, ButtonSize, ButtonVariant},
    dialog::{dialog_close, dialog_footer, dialog_header, dialog_popup, dialog_title, dialog_with},
    scroll_area::scroll_area_scrollbar_for,
    theme::UiTheme,
    toggle::{Toggle, ToggleSize, ToggleVariant},
};

use crate::{
    engine::{
        project::format_bytes,
        updater::{self, CURRENT_VERSION, CheckOutcome, DownloadPhase, RELEASES_PAGE_URL, ReleaseInfo, StagedUpdate, UpdateProgress},
    },
    settings,
};

use super::{
    Workspace,
    dialogs::{btn_fg, button_content, icon_svg},
};

pub(super) enum UpdateState {
    Idle,
    Checking { silent: bool },
    UpToDate { latest_tag: String },
    Available(ReleaseInfo),
    Downloading {
        release: ReleaseInfo,
        downloaded: u64,
        total: u64,
        phase: DownloadPhase,
    },
    ReadyToInstall {
        release: ReleaseInfo,
        staged: StagedUpdate,
    },
    Error {
        message: String,
        release_url: String,
    },
}

impl Workspace {
    pub(super) fn open_update_dialog(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.update_dialog_handle.open(w, cx);
        match &mut self.update_state {
            UpdateState::Checking { silent } if *silent => {
                *silent = false;
                cx.notify();
            }
            UpdateState::Idle | UpdateState::Error { .. } => {
                self.check_for_updates(false, w, cx);
            }
            _ => cx.notify(),
        }
    }

    pub(super) fn check_for_updates(&mut self, silent: bool, w: &mut Window, cx: &mut Context<Self>) {
        if matches!(
            self.update_state,
            UpdateState::Checking { .. } | UpdateState::Downloading { .. } | UpdateState::ReadyToInstall { .. }
        ) {
            return;
        }
        self.update_state = UpdateState::Checking { silent };
        cx.notify();
        let (tx_done, rx_slot) = (
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
            Arc::new(Mutex::new(None::<Result<CheckOutcome, String>>)),
        );
        let worker_done = Arc::clone(&tx_done);
        let worker_slot = Arc::clone(&rx_slot);
        std::thread::spawn(move || {
            struct DoneGuard(Arc<std::sync::atomic::AtomicBool>);
            impl Drop for DoneGuard {
                fn drop(&mut self) {
                    self.0.store(true, std::sync::atomic::Ordering::Release);
                }
            }
            let _guard = DoneGuard(worker_done);
            let outcome = updater::check_for_updates();
            if let Ok(mut guard) = worker_slot.lock() {
                *guard = Some(outcome);
            }
        });
        cx.spawn_in(w, async move |view, cx| {
            loop {
                if tx_done.load(std::sync::atomic::Ordering::Acquire) {
                    break;
                }
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(80))
                    .await;
            }
            let outcome = rx_slot
                .lock()
                .ok()
                .and_then(|mut g| g.take())
                .unwrap_or_else(|| Err("检查更新任务异常中断。".to_owned()));
            let _ = view.update_in(cx, move |this, w, cx| {
                let effective_silent = match this.update_state {
                    UpdateState::Checking { silent } => silent,
                    _ => silent,
                };
                match outcome {
                    Ok(CheckOutcome::UpdateAvailable(release)) => {
                        let skipped = this
                            .update_settings
                            .skipped_version
                            .as_deref()
                            .is_some_and(|v| v.eq_ignore_ascii_case(&release.version));
                        let should_popup = effective_silent
                            && !skipped
                            && this.confirm_prompt.is_none()
                            && !this.project_dialog_handle.is_open()
                            && !this.update_dialog_handle.is_open();
                        this.update_state = UpdateState::Available(release);
                        if should_popup {
                            this.update_dialog_handle.open(w, cx);
                        }
                    }
                    Ok(CheckOutcome::UpToDate { latest_tag }) => {
                        this.update_state = UpdateState::UpToDate { latest_tag };
                    }
                    Ok(CheckOutcome::NoPublishedRelease) => {
                        this.update_state = UpdateState::UpToDate {
                            latest_tag: String::new(),
                        };
                    }
                    Err(message) => {
                        if effective_silent && !this.update_dialog_handle.is_open() {
                            this.update_state = UpdateState::Idle;
                        } else {
                            this.update_state = UpdateState::Error {
                                message,
                                release_url: RELEASES_PAGE_URL.to_owned(),
                            };
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn start_update_download(&mut self, release: ReleaseInfo, w: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.update_state, UpdateState::Downloading { .. }) {
            return;
        }
        let progress = Arc::new(UpdateProgress::new(release.asset.size));
        let result_slot: Arc<Mutex<Option<Result<StagedUpdate, String>>>> =
            Arc::new(Mutex::new(None));
        self.update_progress = Some(Arc::clone(&progress));
        self.update_state = UpdateState::Downloading {
            release: release.clone(),
            downloaded: 0,
            total: release.asset.size,
            phase: DownloadPhase::Downloading,
        };
        cx.notify();

        let thread_release = release.clone();
        let thread_progress = Arc::clone(&progress);
        let thread_slot = Arc::clone(&result_slot);
        std::thread::spawn(move || {
            struct DoneGuard(Arc<UpdateProgress>);
            impl Drop for DoneGuard {
                fn drop(&mut self) {
                    self.0.mark_done();
                }
            }
            let _guard = DoneGuard(thread_progress.clone());
            let result = updater::download_and_stage_update(&thread_release, &thread_progress);
            if let Ok(mut guard) = thread_slot.lock() {
                *guard = Some(result);
            }
        });

        let poll_progress = Arc::clone(&progress);
        cx.spawn_in(w, async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(100))
                    .await;
                let (downloaded, total, phase) = poll_progress.snapshot();
                let done = poll_progress.is_done();
                let still_alive = view
                    .update(cx, |this, cx| {
                        if !done {
                            if let UpdateState::Downloading {
                                downloaded: d,
                                total: t,
                                phase: p,
                                ..
                            } = &mut this.update_state
                            {
                                *d = downloaded;
                                *t = total;
                                *p = phase;
                                cx.notify();
                            }
                        }
                    })
                    .is_ok();
                if !still_alive || done {
                    break;
                }
            }
            let cancelled = poll_progress.is_cancelled();
            let result = result_slot
                .lock()
                .ok()
                .and_then(|mut g| g.take())
                .unwrap_or_else(|| Err("下载任务异常中断。".to_owned()));
            let _ = view.update(cx, move |this, cx| {
                this.update_progress = None;
                match result {
                    Ok(staged) => {
                        this.update_state = UpdateState::ReadyToInstall {
                            release: release.clone(),
                            staged,
                        };
                    }
                    Err(_) if cancelled => {
                        this.update_state = UpdateState::Available(release.clone());
                    }
                    Err(message) => {
                        this.update_state = UpdateState::Error {
                            message,
                            release_url: release.html_url.clone(),
                        };
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn cancel_update_download(&mut self, cx: &mut Context<Self>) {
        if let Some(progress) = self.update_progress.as_ref() {
            progress.request_cancel();
            cx.notify();
        }
    }

    fn skip_update_version(&mut self, version: String, w: &mut Window, cx: &mut Context<Self>) {
        self.update_settings.skipped_version = Some(version.clone());
        if let Err(err) = settings::save_update_settings(&self.update_settings) {
            self.message(format!("保存跳过版本设置失败：{err}"), true, cx);
        } else {
            self.message(format!("已跳过版本 v{version}，后续启动将不再自动提示。"), false, cx);
        }
        self.update_dialog_handle.close(w, cx);
        cx.notify();
    }

    fn toggle_auto_check_updates(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.update_settings.auto_check = enabled;
        if let Err(err) = settings::save_update_settings(&self.update_settings) {
            self.message(format!("保存更新设置失败：{err}"), true, cx);
        }
        cx.notify();
    }

    fn apply_staged_update_and_restart(
        &mut self,
        staged: StagedUpdate,
        release_url: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy {
            self.message("请等待当前文件操作完成后再重启更新。", false, cx);
            return;
        }
        if self.active_project.is_some() {
            self.flush_pending_edits(w, cx);
            if let Err(err) = self.save_active_project_spec_sync(None) {
                self.update_state = UpdateState::Error {
                    message: format!("重启更新前保存项目到数据库失败：{err}"),
                    release_url,
                };
                cx.notify();
                return;
            }
            self.saved = self.content.revision;
        }
        if let Err(err) = updater::launch_updater_helper(&staged) {
            self.update_state = UpdateState::Error {
                message: err,
                release_url,
            };
            cx.notify();
            return;
        }
        if let Ok(mut guard) = self.worker.lock() {
            guard.clear();
        }
        self.shutdown_docks(w, cx);
        cx.quit();
    }

    pub(super) fn render_update_dialog(&self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        enum DialogView {
            Checking,
            UpToDate { latest_tag: String },
            Available(ReleaseInfo),
            Downloading {
                release: ReleaseInfo,
                downloaded: u64,
                total: u64,
                phase: DownloadPhase,
            },
            ReadyToInstall {
                release: ReleaseInfo,
                staged: StagedUpdate,
                standalone_dirty: bool,
            },
            Error {
                message: String,
                release_url: String,
            },
        }
        let update_open = self.update_dialog_handle.is_open();
        let standalone_dirty = update_open && self.active_project.is_none() && self.dirty(cx);
        let view_data = if !update_open {
            DialogView::Checking
        } else {
            match &self.update_state {
                UpdateState::Idle | UpdateState::Checking { .. } => DialogView::Checking,
                UpdateState::UpToDate { latest_tag } => DialogView::UpToDate {
                    latest_tag: latest_tag.clone(),
                },
                UpdateState::Available(release) => DialogView::Available(release.clone()),
                UpdateState::Downloading {
                    release,
                    downloaded,
                    total,
                    phase,
                } => DialogView::Downloading {
                    release: release.clone(),
                    downloaded: *downloaded,
                    total: *total,
                    phase: *phase,
                },
                UpdateState::ReadyToInstall { release, staged } => DialogView::ReadyToInstall {
                    release: release.clone(),
                    staged: staged.clone(),
                    standalone_dirty,
                },
                UpdateState::Error {
                    message,
                    release_url,
                } => DialogView::Error {
                    message: message.clone(),
                    release_url: release_url.clone(),
                },
            }
        };
        let auto_check = self.update_settings.auto_check;
        let show_recheck = matches!(self.update_state, UpdateState::UpToDate { .. });
        let notes_scroll = self.update_notes_scroll.clone();
        let handle_close = self.update_dialog_handle.clone();
        let weak = cx.weak_entity();

        dialog_with(
            "workspace.update",
            &self.update_dialog_handle,
            move |_w, cx| {
                let theme = UiTheme::read(cx).clone();
                let primary_fg = btn_fg(&theme, ButtonVariant::Default);
                let outline_fg = btn_fg(&theme, ButtonVariant::Outline);
                let ghost_fg = btn_fg(&theme, ButtonVariant::Ghost);
                let w_toggle = weak.clone();
                let w_recheck = weak.clone();
                let close_h = handle_close.clone();

                let body: AnyElement = match &view_data {
                    DialogView::Checking => div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .px(px(14.))
                        .py(px(18.))
                        .rounded(theme.radius.lg)
                        .border_1()
                        .border_color(theme.colors.border)
                        .bg(theme.colors.card)
                        .child(icon_svg(LucideIcon::RefreshCw, 18., theme.colors.muted_foreground))
                        .child(
                            div()
                                .text_size(px(13.))
                                .text_color(theme.colors.foreground)
                                .child("正在连接 GitHub Releases 检查最新版本…"),
                        )
                        .into_any_element(),

                    DialogView::UpToDate { latest_tag } => {
                        let detail = if latest_tag.is_empty() {
                            "仓库暂无已发布的正式版本。".to_owned()
                        } else {
                            format!("当前版本 v{CURRENT_VERSION}（最新正式版：{latest_tag}）")
                        };
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .px(px(14.))
                            .py(px(16.))
                            .rounded(theme.radius.lg)
                            .border_1()
                            .border_color(theme.colors.border)
                            .bg(theme.colors.card)
                            .child(icon_svg(LucideIcon::CircleCheck, 20., theme.colors.primary))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(3.))
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .child("当前已是最新版本"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(theme.colors.muted_foreground)
                                            .child(detail),
                                    ),
                            )
                            .into_any_element()
                    }

                    DialogView::Available(release) => {
                        let rel_dl = release.clone();
                        let rel_skip = release.version.clone();
                        let rel_url = release.html_url.clone();
                        let w_dl = weak.clone();
                        let w_skip = weak.clone();
                        let date_str = release
                            .published_at
                            .get(..10)
                            .unwrap_or(release.published_at.as_str())
                            .to_owned();
                        let notes_lines: Vec<String> = if release.body.trim().is_empty() {
                            vec!["此版本未附带更新说明。".to_owned()]
                        } else {
                            release.body.lines().map(|l| l.trim_end().to_owned()).collect()
                        };
                        let notes_box = div()
                            .relative()
                            .w_full()
                            .rounded(theme.radius.md)
                            .border_1()
                            .border_color(theme.colors.border)
                            .bg(theme.colors.muted.opacity(0.35))
                            .child(
                                div()
                                    .id("update-notes-scroll")
                                    .max_h(px(220.))
                                    .overflow_y_scroll()
                                    .track_scroll(&notes_scroll)
                                    .px(px(12.))
                                    .py(px(10.))
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.))
                                    .children(notes_lines.into_iter().map(|line| {
                                        if line.trim().is_empty() {
                                            div().h(px(6.)).into_any_element()
                                        } else {
                                            div()
                                                .text_size(px(12.))
                                                .text_color(theme.colors.foreground)
                                                .child(line)
                                                .into_any_element()
                                        }
                                    })),
                            )
                            .child(scroll_area_scrollbar_for("update-notes-v-scroll", &notes_scroll, cx));
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(12.))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.))
                                    .px(px(14.))
                                    .py(px(12.))
                                    .rounded(theme.radius.lg)
                                    .border_1()
                                    .border_color(theme.colors.border)
                                    .bg(theme.colors.card)
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(8.))
                                            .child(icon_svg(LucideIcon::CircleArrowUp, 18., theme.colors.primary))
                                            .child(
                                                div()
                                                    .text_size(px(14.))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .child(format!("发现新版本：v{CURRENT_VERSION} → v{}", release.version)),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_wrap()
                                            .items_center()
                                            .gap(px(8.))
                                            .text_size(px(11.))
                                            .text_color(theme.colors.muted_foreground)
                                            .when(!date_str.is_empty(), |d| d.child(format!("发布日期：{date_str}")))
                                            .child(format!("安装包：{}", release.asset.name))
                                            .when(release.asset.size > 0, |d| {
                                                d.child(format!("大小：{}", format_bytes(release.asset.size)))
                                            }),
                                    ),
                            )
                            .child(notes_box)
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(
                                        Button::new("update-download-start")
                                            .variant(ButtonVariant::Default)
                                            .size(ButtonSize::Sm)
                                            .on_click(move |_, w, cx| {
                                                let rel = rel_dl.clone();
                                                let _ = w_dl.update(cx, |this, cx| {
                                                    this.start_update_download(rel, w, cx);
                                                });
                                            })
                                            .child(button_content(LucideIcon::CloudDownload, "立即下载更新", primary_fg)),
                                    )
                                    .child(
                                        Button::new("update-open-release")
                                            .variant(ButtonVariant::Outline)
                                            .size(ButtonSize::Sm)
                                            .on_click(move |_, _, cx| {
                                                cx.open_url(&rel_url);
                                            })
                                            .child(button_content(LucideIcon::ExternalLink, "打开发布页", outline_fg)),
                                    )
                                    .child(div().flex_1())
                                    .child(
                                        Button::new("update-skip-version")
                                            .variant(ButtonVariant::Ghost)
                                            .size(ButtonSize::Sm)
                                            .on_click(move |_, w, cx| {
                                                let ver = rel_skip.clone();
                                                let _ = w_skip.update(cx, |this, cx| {
                                                    this.skip_update_version(ver, w, cx);
                                                });
                                            })
                                            .child(div().text_color(ghost_fg).child("跳过此版本")),
                                    ),
                            )
                            .into_any_element()
                    }

                    DialogView::Downloading {
                        release,
                        downloaded,
                        total,
                        phase,
                    } => {
                        let w_cancel = weak.clone();
                        let (phase_label, can_cancel) = match phase {
                            DownloadPhase::Downloading => (format!("正在下载 v{} 更新包…", release.version), true),
                            DownloadPhase::Verifying => ("正在校验 SHA-256…".to_owned(), false),
                            DownloadPhase::Extracting => ("正在解压更新包…".to_owned(), false),
                        };
                        let frac = if *total > 0 {
                            (*downloaded as f32 / *total as f32).clamp(0.0, 1.0)
                        } else if matches!(phase, DownloadPhase::Verifying | DownloadPhase::Extracting) {
                            1.0
                        } else {
                            0.0
                        };
                        let progress_text = if *total > 0 {
                            format!("{} / {} · {:.0}%", format_bytes(*downloaded), format_bytes(*total), frac * 100.0)
                        } else {
                            format!("已下载 {}", format_bytes(*downloaded))
                        };
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(12.))
                            .px(px(14.))
                            .py(px(14.))
                            .rounded(theme.radius.lg)
                            .border_1()
                            .border_color(theme.colors.border)
                            .bg(theme.colors.card)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(8.))
                                            .child(icon_svg(LucideIcon::CloudDownload, 16., theme.colors.primary))
                                            .child(
                                                div()
                                                    .text_size(px(13.))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .child(phase_label),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(theme.colors.muted_foreground)
                                            .child(progress_text),
                                    ),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .h(px(8.))
                                    .rounded(px(4.))
                                    .bg(theme.colors.muted)
                                    .overflow_hidden()
                                    .child(div().h_full().w(relative(frac)).rounded(px(4.)).bg(theme.colors.primary)),
                            )
                            .when(can_cancel, |d| {
                                d.child(
                                    div().flex().justify_end().child(
                                        Button::new("update-cancel-download")
                                            .variant(ButtonVariant::Outline)
                                            .size(ButtonSize::Xs)
                                            .on_click(move |_, _, cx| {
                                                let _ = w_cancel.update(cx, |this, cx| {
                                                    this.cancel_update_download(cx);
                                                });
                                            })
                                            .child(div().text_color(outline_fg).child("取消下载")),
                                    ),
                                )
                            })
                            .into_any_element()
                    }

                    DialogView::ReadyToInstall {
                        release,
                        staged,
                        standalone_dirty,
                    } => {
                        let staged_apply = staged.clone();
                        let rel_url = release.html_url.clone();
                        let w_apply = weak.clone();
                        let later_h = handle_close.clone();
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(12.))
                            .child(
                                div()
                                    .flex()
                                    .items_start()
                                    .gap(px(12.))
                                    .px(px(14.))
                                    .py(px(14.))
                                    .rounded(theme.radius.lg)
                                    .border_1()
                                    .border_color(theme.colors.border)
                                    .bg(theme.colors.card)
                                    .child(icon_svg(LucideIcon::PackageCheck, 20., theme.colors.primary))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(4.))
                                            .child(
                                                div()
                                                    .text_size(px(13.))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .child(format!("v{} 已准备就绪", release.version)),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(12.))
                                                    .text_color(theme.colors.muted_foreground)
                                                    .child(format!(
                                                        "v{} 已下载并校验完成。点击下方按钮将关闭程序、自动替换文件并重新启动。",
                                                        release.version
                                                    )),
                                            ),
                                    ),
                            )
                            .when(*standalone_dirty, |d| {
                                d.child(
                                    div()
                                        .flex()
                                        .items_start()
                                        .gap(px(8.))
                                        .px(px(12.))
                                        .py(px(10.))
                                        .rounded(theme.radius.md)
                                        .border_1()
                                        .border_color(theme.colors.destructive)
                                        .bg(theme.control().destructive_background)
                                        .child(icon_svg(LucideIcon::TriangleAlert, 15., theme.colors.destructive))
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .text_color(theme.colors.destructive)
                                                .child("当前有未保存的独立编辑内容，建议先导出 Spec 或新建项目保存后再重启更新。"),
                                        ),
                                )
                            })
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(
                                        Button::new("update-install-restart")
                                            .variant(ButtonVariant::Default)
                                            .size(ButtonSize::Sm)
                                            .on_click(move |_, w, cx| {
                                                let s = staged_apply.clone();
                                                let u = rel_url.clone();
                                                let _ = w_apply.update(cx, |this, cx| {
                                                    this.apply_staged_update_and_restart(s, u, w, cx);
                                                });
                                            })
                                            .child(button_content(LucideIcon::RefreshCw, "立即安装并重启", primary_fg)),
                                    )
                                    .child(
                                        Button::new("update-install-later")
                                            .variant(ButtonVariant::Outline)
                                            .size(ButtonSize::Sm)
                                            .on_click(move |_, w, cx| {
                                                later_h.close(w, cx);
                                            })
                                            .child(div().text_color(outline_fg).child("稍后")),
                                    ),
                            )
                            .into_any_element()
                    }

                    DialogView::Error {
                        message,
                        release_url,
                    } => {
                        let w_retry = weak.clone();
                        let url_open = release_url.clone();
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(12.))
                            .child(
                                div()
                                    .flex()
                                    .items_start()
                                    .gap(px(10.))
                                    .px(px(14.))
                                    .py(px(12.))
                                    .rounded(theme.radius.lg)
                                    .border_1()
                                    .border_color(theme.colors.destructive)
                                    .bg(theme.control().destructive_background)
                                    .child(icon_svg(LucideIcon::TriangleAlert, 16., theme.colors.destructive))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(theme.colors.destructive)
                                            .child(message.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(
                                        Button::new("update-retry")
                                            .variant(ButtonVariant::Default)
                                            .size(ButtonSize::Sm)
                                            .on_click(move |_, w, cx| {
                                                let _ = w_retry.update(cx, |this, cx| {
                                                    this.check_for_updates(false, w, cx);
                                                });
                                            })
                                            .child(button_content(LucideIcon::RefreshCw, "重试检查", primary_fg)),
                                    )
                                    .child(
                                        Button::new("update-error-open-page")
                                            .variant(ButtonVariant::Outline)
                                            .size(ButtonSize::Sm)
                                            .on_click(move |_, _, cx| {
                                                cx.open_url(&url_open);
                                            })
                                            .child(button_content(LucideIcon::ExternalLink, "打开发布页", outline_fg)),
                                    ),
                            )
                            .into_any_element()
                    }
                };

                div()
                    .w_full()
                    .flex()
                    .justify_center()
                    .px(px(20.))
                    .pt(px(14.))
                    .pb(px(28.))
                    .child(
                        dialog_popup("workspace.update.popup", "软件更新", cx)
                            .max_w(px(520.))
                            .child(dialog_close("workspace.update.x", cx))
                            .child(
                                dialog_header(cx).child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .items_center()
                                        .gap(px(8.))
                                        .child(dialog_title("workspace.update.title", cx).child("软件更新"))
                                        .child(Badge::new(format!("v{CURRENT_VERSION}")).variant(BadgeVariant::Outline))
                                        .child(Badge::new("GitHub Releases").variant(BadgeVariant::Secondary)),
                                ),
                            )
                            .child(body)
                            .child(
                                dialog_footer(cx)
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        Toggle::new("update-auto-check-toggle")
                                            .variant(ToggleVariant::Outline)
                                            .size(ToggleSize::Sm)
                                            .aria_label("启动时自动检查更新")
                                            .pressed(auto_check)
                                            .h(px(26.))
                                            .px(px(10.))
                                            .text_size(px(12.))
                                            .on_change(move |pressed, _, cx| {
                                                let enabled = *pressed;
                                                let _ = w_toggle.update(cx, |this, cx| {
                                                    this.toggle_auto_check_updates(enabled, cx);
                                                });
                                            })
                                            .child(
                                                div()
                                                    .text_color(if auto_check {
                                                        theme.colors.accent_foreground
                                                    } else {
                                                        theme.colors.muted_foreground
                                                    })
                                                    .child("启动时自动检查更新"),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(8.))
                                            .when(show_recheck, |d| {
                                                d.child(
                                                    Button::new("update-recheck")
                                                        .variant(ButtonVariant::Outline)
                                                        .size(ButtonSize::Sm)
                                                        .on_click(move |_, w, cx| {
                                                            let _ = w_recheck.update(cx, |this, cx| {
                                                                this.check_for_updates(false, w, cx);
                                                            });
                                                        })
                                                        .child(button_content(LucideIcon::RefreshCw, "重新检查", outline_fg)),
                                                )
                                            })
                                            .child(
                                                Button::new("workspace.update.close")
                                                    .variant(ButtonVariant::Outline)
                                                    .size(ButtonSize::Sm)
                                                    .on_click(move |_, w, cx| {
                                                        close_h.close(w, cx);
                                                    })
                                                    .child(div().text_color(outline_fg).child("关闭")),
                                            ),
                                    ),
                            ),
                    )
            },
            w,
            cx,
        )
    }
}
