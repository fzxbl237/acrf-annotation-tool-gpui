use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontFace {
    Regular,
    Bold,
    Unicode,
}

impl FontFace {
    pub fn file_name(self) -> &'static str {
        match self {
            FontFace::Regular => "ARIAL.TTF",
            FontFace::Bold => "ARIALBD.TTF",
            FontFace::Unicode => "ARIALUNI.TTF",
        }
    }
}

pub fn resource_candidates(rel: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            out.push(dir.join("resources").join(rel));
            out.push(dir.join(rel));
            if dir
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case("deps"))
            {
                if let Some(parent) = dir.parent() {
                    out.push(parent.join("resources").join(rel));
                    out.push(parent.join(rel));
                }
            }
        }
    }
    out.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("resources").join(rel));
    out
}

pub fn find_resource(rel: &str) -> Result<PathBuf, String> {
    let candidates = resource_candidates(rel);
    if let Some(found) = candidates.iter().find(|p| p.is_file()) {
        return Ok(found.clone());
    }
    let checked = candidates
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join("；");
    Err(format!("找不到资源文件 {rel}。已检查：{checked}"))
}

fn load_font_file(face: FontFace) -> Option<&'static [u8]> {
    let file_name = face.file_name();
    let mut path = find_resource(&format!("Fonts/{file_name}")).ok();
    if path.is_none() {
        if let Some(windir) = std::env::var_os("WINDIR").or_else(|| std::env::var_os("SystemRoot")) {
            let win_font = PathBuf::from(windir).join("Fonts").join(file_name);
            if win_font.is_file() {
                path = Some(win_font);
            }
        }
    }
    let bytes = std::fs::read(path?).ok()?;
    Some(Box::leak(bytes.into_boxed_slice()))
}

pub fn font_bytes(face: FontFace) -> Option<&'static [u8]> {
    static REGULAR: OnceLock<Option<&'static [u8]>> = OnceLock::new();
    static BOLD: OnceLock<Option<&'static [u8]>> = OnceLock::new();
    static UNICODE: OnceLock<Option<&'static [u8]>> = OnceLock::new();
    match face {
        FontFace::Regular => *REGULAR.get_or_init(|| load_font_file(FontFace::Regular)),
        FontFace::Bold => *BOLD.get_or_init(|| load_font_file(FontFace::Bold)),
        FontFace::Unicode => *UNICODE.get_or_init(|| load_font_file(FontFace::Unicode)),
    }
}

pub fn font_face(face: FontFace) -> Option<&'static ttf_parser::Face<'static>> {
    static REGULAR: OnceLock<Option<ttf_parser::Face<'static>>> = OnceLock::new();
    static BOLD: OnceLock<Option<ttf_parser::Face<'static>>> = OnceLock::new();
    static UNICODE: OnceLock<Option<ttf_parser::Face<'static>>> = OnceLock::new();
    let slot = match face {
        FontFace::Regular => &REGULAR,
        FontFace::Bold => &BOLD,
        FontFace::Unicode => &UNICODE,
    };
    slot.get_or_init(|| font_bytes(face).and_then(|b| ttf_parser::Face::parse(b, 0).ok()))
        .as_ref()
}

pub fn startup_font_bytes() -> Vec<Cow<'static, [u8]>> {
    let mut out = Vec::new();
    for face in [FontFace::Regular, FontFace::Bold] {
        if let Some(bytes) = font_bytes(face) {
            out.push(Cow::Borrowed(bytes));
        }
    }
    out
}

pub fn ensure_unicode_font_registered(cx: &gpui_kit::App) {
    static REGISTERED: AtomicBool = AtomicBool::new(false);
    if REGISTERED.load(Ordering::Acquire) {
        return;
    }
    if let Some(bytes) = font_bytes(FontFace::Unicode) {
        if !REGISTERED.swap(true, Ordering::AcqRel) {
            if let Err(error) = cx.text_system().add_fonts(vec![Cow::Borrowed(bytes)]) {
                eprintln!("无法加载中文字体 ARIALUNI.TTF，将使用系统字体：{error}");
            }
        }
    }
}
