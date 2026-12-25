//! Shared UI helpers and confirmation alert dialog rendering.

use std::path::Path;
use std::sync::{Arc, LazyLock};

use gpui_icons::{LucideIcon, lucide};
use gpui_kit::{prelude::*, *};
use gpuicn::{
    alert_dialog::{alert_dialog_action, alert_dialog_cancel, alert_dialog_with},
    button::{Button, ButtonVariant},
    dialog::{dialog_description, dialog_footer, dialog_header, dialog_popup, dialog_title},
    theme::UiTheme,
};

use super::Workspace;

pub(super) struct ConfirmPrompt {
    pub title: SharedString,
    pub detail: SharedString,
    pub confirm_label: SharedString,
    pub destructive: bool,
    pub on_confirm: Option<Box<dyn FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>)>>,
    pub secondary_label: Option<SharedString>,
    pub secondary_destructive: bool,
    pub on_secondary: Option<Box<dyn FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>)>>,
}

static APP_LOGO: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Png,
        include_bytes!("../../assets/app-logo.png").to_vec(),
    ))
});

pub(super) fn filename(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

pub(super) fn color(value: &str, default: u32) -> Rgba {
    let value = value.trim_start_matches('#');
    match (value.len(), u32::from_str_radix(value, 16)) {
        (8, Ok(argb)) => rgba(argb.rotate_left(8)),
        (6, Ok(value)) => rgb(value),
        _ => rgb(default),
    }
}

pub(super) fn app_logo(size: f32) -> Img {
    img(APP_LOGO.clone()).size(px(size)).flex_shrink_0().rounded(px(3.))
}

pub(super) fn icon_svg(icon: LucideIcon, size: f32, color: Rgba) -> Svg {
    lucide(icon).size(px(size)).flex_shrink_0().text_color(color)
}

pub(super) fn button_content(icon: LucideIcon, label: impl Into<SharedString>, color: Rgba) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(5.))
        .child(icon_svg(icon, 13., color))
        .child(label.into())
}

pub(super) fn btn_fg(theme: &UiTheme, variant: ButtonVariant) -> Rgba {
    match variant {
        ButtonVariant::Default => theme.colors.primary_foreground,
        ButtonVariant::Secondary => theme.colors.secondary_foreground,
        ButtonVariant::Destructive => theme.colors.destructive,
        _ => theme.colors.foreground,
    }
}

pub(super) fn muted(text: impl Into<SharedString>, theme: &UiTheme) -> Div {
    div()
        .text_color(theme.colors.muted_foreground)
        .text_size(px(12.))
        .child(text.into())
}

impl Workspace {
    pub(super) fn confirm(
        &mut self,
        title: &str,
        detail: &str,
        confirm_label: &str,
        destructive: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
        yes: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        self.set_busy(true, cx);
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
    pub(super) fn confirm_with_secondary(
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
        self.set_busy(true, cx);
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

    pub(super) fn render_confirm_dialog(&self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
        alert_dialog_with(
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
                                        this.set_busy(false, cx);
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
                    this.set_busy(false, cx);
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
                this.set_busy(false, cx);
                this.confirm_prompt = None;
                cx.notify();
            });
            true
        })
    }
}
