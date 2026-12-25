#![windows_subsystem = "windows"]

use gpui_icons::LucideAssetSource;
use gpui_kit::{prelude::*, *};
use gpuicn::theme::{Appearance, UiTheme};
use gpuicn::title_bar::{title_bar_options, title_bar_window_options};

mod datagrid;
mod dock;
mod engine;
mod model;
mod settings;
mod ui;

fn build_theme_pair() -> (UiTheme, UiTheme) {
    let mut light = UiTheme::neutral_light();
    light.fonts.body = "Microsoft YaHei UI".into();
    light.fonts.heading = "Microsoft YaHei UI".into();

    let mut dark = UiTheme::neutral_dark();
    dark.fonts.body = "Microsoft YaHei UI".into();
    dark.fonts.heading = "Microsoft YaHei UI".into();

    (light, dark)
}

fn main() {
    gpui_kit::platform::application()
        .with_assets(LucideAssetSource)
        .run(|cx| {
            gpuicn::init(cx);
            let fonts = engine::resources::startup_font_bytes();
            if !fonts.is_empty() {
                if let Err(error) = cx.text_system().add_fonts(fonts) {
                    eprintln!("无法加载随附字体，将使用系统字体：{error}");
                }
            }
            let (light, dark) = build_theme_pair();
            UiTheme::set_pair(cx, light, dark);
            UiTheme::set_appearance(cx, Appearance::Light);
            cx.on_window_closed(|cx, _| if cx.windows().is_empty() { cx.quit() }).detach();
            let bounds = Bounds::centered(None, size(px(1320.), px(840.)), cx);
            cx.open_window(WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(960.), px(640.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("aCRF  ·  注释工作台".into()),
                    ..title_bar_options()
                }),
                ..title_bar_window_options()
            }, |window, cx| {
                let view = cx.new(|cx| ui::Workspace::new(window, cx));
                view.update(cx, |workspace, cx| workspace.restore_floating_windows(window, cx));
                view
            }).detach_and_log_err(cx);
            cx.activate(true);
        });
}
