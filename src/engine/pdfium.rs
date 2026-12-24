use std::ffi::{c_char, c_double, c_float, c_int, c_uint, c_ulong, c_void};
use std::sync::{Arc, Mutex, OnceLock};

use libloading::Library;

use crate::model::Page;

use super::resources::find_resource;
use super::Frame;

pub const MAX_RENDER_LONG_EDGE: i32 = 2400;
const FPDF_BITMAP_BGRA: c_int = 4;
const FPDF_PAGEOBJ_PATH: c_int = 2;
const FPDF_PAGEOBJ_FORM: c_int = 5;

static PDFIUM_GATE: Mutex<()> = Mutex::new(());
static PDFIUM_API: OnceLock<Result<PdfiumApi, String>> = OnceLock::new();

#[repr(C)]
struct LibraryConfig {
    version: c_int,
    user_font_paths: *const *const c_char,
    isolate: *mut c_void,
    v8_embedder_slot: c_uint,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct FsSizeF {
    width: c_float,
    height: c_float,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct FsMatrix {
    a: c_float,
    b: c_float,
    c: c_float,
    d: c_float,
    e: c_float,
    f: c_float,
}

impl Default for FsMatrix {
    fn default() -> Self {
        Self { a: 1., b: 0., c: 0., d: 1., e: 0., f: 0. }
    }
}

impl FsMatrix {
    fn concat(local: Self, parent: Self) -> Self {
        Self {
            a: local.a * parent.a + local.b * parent.c,
            b: local.a * parent.b + local.b * parent.d,
            c: local.c * parent.a + local.d * parent.c,
            d: local.c * parent.b + local.d * parent.d,
            e: local.e * parent.a + local.f * parent.c + parent.e,
            f: local.e * parent.b + local.f * parent.d + parent.f,
        }
    }

    fn apply(self, x: f64, y: f64) -> (f64, f64) {
        (
            f64::from(self.a) * x + f64::from(self.c) * y + f64::from(self.e),
            f64::from(self.b) * x + f64::from(self.d) * y + f64::from(self.f),
        )
    }
}

#[allow(non_snake_case)]
struct PdfiumApi {
    _lib: Library,
    FPDF_InitLibraryWithConfig: unsafe extern "C" fn(*const LibraryConfig),
    FPDF_LoadMemDocument64: unsafe extern "C" fn(*const c_void, usize, *const c_char) -> *mut c_void,
    FPDF_GetLastError: unsafe extern "C" fn() -> c_ulong,
    FPDF_CloseDocument: unsafe extern "C" fn(*mut c_void),
    FPDF_GetPageCount: unsafe extern "C" fn(*mut c_void) -> c_int,
    FPDF_GetPageSizeByIndexF: unsafe extern "C" fn(*mut c_void, c_int, *mut FsSizeF) -> c_int,
    FPDF_GetPageWidthF: unsafe extern "C" fn(*mut c_void) -> c_float,
    FPDF_GetPageHeightF: unsafe extern "C" fn(*mut c_void) -> c_float,
    FPDF_LoadPage: unsafe extern "C" fn(*mut c_void, c_int) -> *mut c_void,
    FPDF_ClosePage: unsafe extern "C" fn(*mut c_void),
    FPDF_DeviceToPage: unsafe extern "C" fn(
        *mut c_void,
        c_int,
        c_int,
        c_int,
        c_int,
        c_int,
        c_int,
        c_int,
        *mut c_double,
        *mut c_double,
    ) -> c_int,
    FPDFBitmap_CreateEx: unsafe extern "C" fn(c_int, c_int, c_int, *mut c_void, c_int) -> *mut c_void,
    FPDFBitmap_FillRect: unsafe extern "C" fn(*mut c_void, c_int, c_int, c_int, c_int, c_ulong) -> c_int,
    FPDF_RenderPageBitmap: unsafe extern "C" fn(*mut c_void, *mut c_void, c_int, c_int, c_int, c_int, c_int, c_int),
    FPDFBitmap_Destroy: unsafe extern "C" fn(*mut c_void),
    FPDFText_LoadPage: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    FPDFText_ClosePage: unsafe extern "C" fn(*mut c_void),
    FPDFText_CountChars: unsafe extern "C" fn(*mut c_void) -> c_int,
    FPDFText_GetUnicode: unsafe extern "C" fn(*mut c_void, c_int) -> c_uint,
    FPDFText_GetCharBox: unsafe extern "C" fn(
        *mut c_void,
        c_int,
        *mut c_double,
        *mut c_double,
        *mut c_double,
        *mut c_double,
    ) -> c_int,
    FPDFText_GetCharOrigin: unsafe extern "C" fn(*mut c_void, c_int, *mut c_double, *mut c_double) -> c_int,
    FPDFText_GetFontSize: unsafe extern "C" fn(*mut c_void, c_int) -> c_double,
    FPDFText_GetFontInfo: unsafe extern "C" fn(*mut c_void, c_int, *mut c_void, c_ulong, *mut c_int) -> c_ulong,
    FPDFText_GetFillColor: unsafe extern "C" fn(
        *mut c_void,
        c_int,
        *mut c_uint,
        *mut c_uint,
        *mut c_uint,
        *mut c_uint,
    ) -> c_int,
    FPDFPage_CountObjects: unsafe extern "C" fn(*mut c_void) -> c_int,
    FPDFPage_GetObject: unsafe extern "C" fn(*mut c_void, c_int) -> *mut c_void,
    FPDFPageObj_GetType: unsafe extern "C" fn(*mut c_void) -> c_int,
    FPDFPageObj_GetBounds: unsafe extern "C" fn(*mut c_void, *mut c_float, *mut c_float, *mut c_float, *mut c_float) -> c_int,
    FPDFPageObj_GetMatrix: unsafe extern "C" fn(*mut c_void, *mut FsMatrix) -> c_int,
    FPDFPath_GetDrawMode: unsafe extern "C" fn(*mut c_void, *mut c_int, *mut c_int) -> c_int,
    FPDFFormObj_CountObjects: unsafe extern "C" fn(*mut c_void) -> c_int,
    FPDFFormObj_GetObject: unsafe extern "C" fn(*mut c_void, c_int) -> *mut c_void,
}

unsafe impl Send for PdfiumApi {}
unsafe impl Sync for PdfiumApi {}

fn api() -> Result<&'static PdfiumApi, String> {
    let res = PDFIUM_API.get_or_init(|| {
        let dll = find_resource("pdfium.dll")?;
        unsafe {
            let lib = Library::new(&dll)
                .map_err(|e| format!("无法加载 PDFium（{}）：{e}", dll.display()))?;
            macro_rules! sym {
                ($name:literal, $ty:ty) => {{
                    *lib.get::<$ty>($name)
                        .map_err(|e| format!("PDFium 缺少导出函数 {}：{e}", String::from_utf8_lossy($name)))?
                }};
            }
            let api = PdfiumApi {
                FPDF_InitLibraryWithConfig: sym!(b"FPDF_InitLibraryWithConfig\0", _),
                FPDF_LoadMemDocument64: sym!(b"FPDF_LoadMemDocument64\0", _),
                FPDF_GetLastError: sym!(b"FPDF_GetLastError\0", _),
                FPDF_CloseDocument: sym!(b"FPDF_CloseDocument\0", _),
                FPDF_GetPageCount: sym!(b"FPDF_GetPageCount\0", _),
                FPDF_GetPageSizeByIndexF: sym!(b"FPDF_GetPageSizeByIndexF\0", _),
                FPDF_GetPageWidthF: sym!(b"FPDF_GetPageWidthF\0", _),
                FPDF_GetPageHeightF: sym!(b"FPDF_GetPageHeightF\0", _),
                FPDF_LoadPage: sym!(b"FPDF_LoadPage\0", _),
                FPDF_ClosePage: sym!(b"FPDF_ClosePage\0", _),
                FPDF_DeviceToPage: sym!(b"FPDF_DeviceToPage\0", _),
                FPDFBitmap_CreateEx: sym!(b"FPDFBitmap_CreateEx\0", _),
                FPDFBitmap_FillRect: sym!(b"FPDFBitmap_FillRect\0", _),
                FPDF_RenderPageBitmap: sym!(b"FPDF_RenderPageBitmap\0", _),
                FPDFBitmap_Destroy: sym!(b"FPDFBitmap_Destroy\0", _),
                FPDFText_LoadPage: sym!(b"FPDFText_LoadPage\0", _),
                FPDFText_ClosePage: sym!(b"FPDFText_ClosePage\0", _),
                FPDFText_CountChars: sym!(b"FPDFText_CountChars\0", _),
                FPDFText_GetUnicode: sym!(b"FPDFText_GetUnicode\0", _),
                FPDFText_GetCharBox: sym!(b"FPDFText_GetCharBox\0", _),
                FPDFText_GetCharOrigin: sym!(b"FPDFText_GetCharOrigin\0", _),
                FPDFText_GetFontSize: sym!(b"FPDFText_GetFontSize\0", _),
                FPDFText_GetFontInfo: sym!(b"FPDFText_GetFontInfo\0", _),
                FPDFText_GetFillColor: sym!(b"FPDFText_GetFillColor\0", _),
                FPDFPage_CountObjects: sym!(b"FPDFPage_CountObjects\0", _),
                FPDFPage_GetObject: sym!(b"FPDFPage_GetObject\0", _),
                FPDFPageObj_GetType: sym!(b"FPDFPageObj_GetType\0", _),
                FPDFPageObj_GetBounds: sym!(b"FPDFPageObj_GetBounds\0", _),
                FPDFPageObj_GetMatrix: sym!(b"FPDFPageObj_GetMatrix\0", _),
                FPDFPath_GetDrawMode: sym!(b"FPDFPath_GetDrawMode\0", _),
                FPDFFormObj_CountObjects: sym!(b"FPDFFormObj_CountObjects\0", _),
                FPDFFormObj_GetObject: sym!(b"FPDFFormObj_GetObject\0", _),
                _lib: lib,
            };
            let cfg = LibraryConfig {
                version: 2,
                user_font_paths: std::ptr::null(),
                isolate: std::ptr::null_mut(),
                v8_embedder_slot: 0,
            };
            (api.FPDF_InitLibraryWithConfig)(&cfg);
            Ok(api)
        }
    });
    res.as_ref().map_err(Clone::clone)
}

#[derive(Clone, Debug)]
pub struct PdfLetter {
    pub value: String,
    pub left: f64,
    pub right: f64,
    pub bottom: f64,
    pub top: f64,
    pub baseline_y: f64,
    pub font_size: f64,
    pub font_name: String,
    pub fill_rgb: (f64, f64, f64),
}

#[derive(Clone, Copy, Debug)]
pub struct PdfPathRect {
    pub left: f64,
    pub right: f64,
    pub bottom: f64,
    pub top: f64,
    pub is_filled: bool,
    #[allow(dead_code)]
    pub is_stroked: bool,
}

impl PdfPathRect {
    pub fn width(self) -> f64 {
        (self.right - self.left).max(0.0)
    }

    pub fn height(self) -> f64 {
        (self.top - self.bottom).max(0.0)
    }
}

pub struct ExtractedPage {
    pub number: i32,
    pub width: f64,
    #[allow(dead_code)]
    pub height: f64,
    pub letters: Vec<PdfLetter>,
    pub paths: Vec<PdfPathRect>,
}

pub struct PdfiumDocument {
    handle: *mut c_void,
    _data: Arc<[u8]>,
    pub pages: Vec<Page>,
}

// PDFium calls are globally serialized through PDFIUM_GATE.
unsafe impl Send for PdfiumDocument {}

impl Drop for PdfiumDocument {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            if let Ok(_guard) = PDFIUM_GATE.lock() {
                if let Ok(api) = api() {
                    unsafe {
                        (api.FPDF_CloseDocument)(self.handle);
                    }
                }
            }
            self.handle = std::ptr::null_mut();
        }
    }
}

impl PdfiumDocument {
    pub fn open(bytes: Arc<[u8]>) -> Result<Self, String> {
        if bytes.is_empty() {
            return Err("PDF 文件为空。".to_owned());
        }
        let api = api()?;
        let _guard = PDFIUM_GATE.lock().map_err(|_| "PDFium 互斥锁已损坏。".to_owned())?;
        let handle = unsafe {
            (api.FPDF_LoadMemDocument64)(bytes.as_ptr().cast::<c_void>(), bytes.len(), std::ptr::null())
        };
        if handle.is_null() {
            let err = unsafe { (api.FPDF_GetLastError)() };
            return Err(match err {
                3 => "PDF 文件格式无效或已损坏。".to_owned(),
                4 => "此 PDF 需要密码才能打开。".to_owned(),
                5 => "不支持此 PDF 的加密方式。".to_owned(),
                _ => format!("无法打开 PDF（PDFium 错误 {err}）。"),
            });
        }
        match read_pages(api, handle) {
            Ok(pages) => Ok(Self { handle, _data: bytes, pages }),
            Err(err) => {
                unsafe { (api.FPDF_CloseDocument)(handle); }
                Err(err)
            }
        }
    }

    pub fn render(&self, page_index: usize, scale: f64) -> Result<Frame, String> {
        if !scale.is_finite() || scale <= 0.0 {
            return Err("scale 必须是有限正数。".to_owned());
        }
        let info = self
            .pages
            .get(page_index)
            .ok_or_else(|| "页码超出范围。".to_owned())?;
        let (width, height) = render_size(info, scale);
        let stride = width
            .checked_mul(4)
            .ok_or_else(|| "渲染图像行宽溢出。".to_owned())?;
        let byte_len = stride
            .checked_mul(height)
            .ok_or_else(|| "渲染图像大小溢出。".to_owned())?;
        let mut pixels = vec![0u8; byte_len];

        let api = api()?;
        let _guard = PDFIUM_GATE.lock().map_err(|_| "PDFium 互斥锁已损坏。".to_owned())?;
        let page = unsafe { (api.FPDF_LoadPage)(self.handle, page_index as c_int) };
        if page.is_null() {
            return Err("无法加载 PDF 页面。".to_owned());
        }
        let result = unsafe {
            let bitmap = (api.FPDFBitmap_CreateEx)(
                width as c_int,
                height as c_int,
                FPDF_BITMAP_BGRA,
                pixels.as_mut_ptr().cast::<c_void>(),
                stride as c_int,
            );
            if bitmap.is_null() {
                Err("无法创建 PDF 渲染位图。".to_owned())
            } else {
                let filled = (api.FPDFBitmap_FillRect)(
                    bitmap,
                    0,
                    0,
                    width as c_int,
                    height as c_int,
                    0xFFFF_FFFF,
                );
                let out = if filled == 0 {
                    Err("无法初始化 PDF 渲染位图。".to_owned())
                } else {
                    // Leave FPDF_ANNOT off: editable annotations are drawn by the UI overlay.
                    (api.FPDF_RenderPageBitmap)(
                        bitmap,
                        page,
                        0,
                        0,
                        width as c_int,
                        height as c_int,
                        0,
                        0,
                    );
                    Ok(())
                };
                (api.FPDFBitmap_Destroy)(bitmap);
                out
            }
        };
        unsafe { (api.FPDF_ClosePage)(page); }
        result?;

        for px in pixels.chunks_exact_mut(4) {
            px[3] = 0xFF;
        }
        Ok(Frame {
            width: width as u32,
            height: height as u32,
            pixels,
        })
    }

    pub fn extract_page(&self, page_index: usize) -> Result<ExtractedPage, String> {
        let info = self
            .pages
            .get(page_index)
            .ok_or_else(|| "页码超出范围。".to_owned())?;
        let api = api()?;
        let _guard = PDFIUM_GATE.lock().map_err(|_| "PDFium 互斥锁已损坏。".to_owned())?;
        let page = unsafe { (api.FPDF_LoadPage)(self.handle, page_index as c_int) };
        if page.is_null() {
            return Err(format!("无法加载 PDF 第 {} 页。", page_index + 1));
        }

        let mut letters = Vec::new();
        let text_page = unsafe { (api.FPDFText_LoadPage)(page) };
        if !text_page.is_null() {
            let count = unsafe { (api.FPDFText_CountChars)(text_page) };
            let mut i = 0;
            while i < count {
                let code = unsafe { (api.FPDFText_GetUnicode)(text_page, i) };
                if code == 0 || code == 0xFFFE || code == 0x000D || code == 0x000A {
                    i += 1;
                    continue;
                }
                let ch = if (0xD800..=0xDBFF).contains(&code) && i + 1 < count {
                    let next = unsafe { (api.FPDFText_GetUnicode)(text_page, i + 1) };
                    if (0xDC00..=0xDFFF).contains(&next) {
                        i += 1;
                        let scalar = 0x10000 + (((code - 0xD800) << 10) | (next - 0xDC00));
                        char::from_u32(scalar)
                    } else {
                        char::from_u32(code)
                    }
                } else {
                    char::from_u32(code)
                };
                let Some(ch) = ch else {
                    i += 1;
                    continue;
                };

                let (mut l, mut r, mut b, mut t) = (0.0, 0.0, 0.0, 0.0);
                let ok_box = unsafe { (api.FPDFText_GetCharBox)(text_page, i, &mut l, &mut r, &mut b, &mut t) } != 0;
                let (mut ox, mut oy) = (l, b);
                let ok_origin = unsafe { (api.FPDFText_GetCharOrigin)(text_page, i, &mut ox, &mut oy) } != 0;
                if ok_box && l.is_finite() && r.is_finite() && b.is_finite() && t.is_finite() {
                    let left = l.min(r);
                    let right = l.max(r);
                    let bottom = b.min(t);
                    let top = b.max(t);
                    let baseline_y = if ok_origin && oy.is_finite() { oy } else { bottom };
                    let font_size = unsafe { (api.FPDFText_GetFontSize)(text_page, i) };
                    let font_size = if font_size.is_finite() && font_size > 0.0 { font_size } else { (top - bottom).max(0.0) };

                    let mut name_buf = [0u8; 128];
                    let mut flags = 0;
                    let name_len = unsafe {
                        (api.FPDFText_GetFontInfo)(
                            text_page,
                            i,
                            name_buf.as_mut_ptr().cast::<c_void>(),
                            name_buf.len() as c_ulong,
                            &mut flags,
                        )
                    } as usize;
                    let font_name = if name_len > 1 {
                        let end = name_len.min(name_buf.len());
                        let slice = &name_buf[..end];
                        let nul = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
                        String::from_utf8_lossy(&slice[..nul]).into_owned()
                    } else {
                        String::new()
                    };

                    let (mut cr, mut cg, mut cb, mut ca) = (0, 0, 0, 255);
                    let fill_rgb = if unsafe { (api.FPDFText_GetFillColor)(text_page, i, &mut cr, &mut cg, &mut cb, &mut ca) } != 0 {
                        (f64::from(cr) / 255.0, f64::from(cg) / 255.0, f64::from(cb) / 255.0)
                    } else {
                        (0.0, 0.0, 0.0)
                    };

                    letters.push(PdfLetter {
                        value: ch.to_string(),
                        left,
                        right,
                        bottom,
                        top,
                        baseline_y,
                        font_size,
                        font_name,
                        fill_rgb,
                    });
                }
                i += 1;
            }
            unsafe { (api.FPDFText_ClosePage)(text_page); }
        }

        let mut paths = Vec::new();
        let obj_count = unsafe { (api.FPDFPage_CountObjects)(page) };
        for idx in 0..obj_count {
            let obj = unsafe { (api.FPDFPage_GetObject)(page, idx) };
            if !obj.is_null() {
                collect_paths(api, obj, FsMatrix::default(), &mut paths, 0);
            }
        }

        unsafe { (api.FPDF_ClosePage)(page); }
        Ok(ExtractedPage {
            number: (page_index + 1) as i32,
            width: info.width,
            height: info.height,
            letters,
            paths,
        })
    }
}

fn collect_paths(
    api: &PdfiumApi,
    obj: *mut c_void,
    parent_matrix: FsMatrix,
    out: &mut Vec<PdfPathRect>,
    depth: u32,
) {
    if depth > 8 {
        return;
    }
    let kind = unsafe { (api.FPDFPageObj_GetType)(obj) };
    if kind == FPDF_PAGEOBJ_FORM {
        let mut local = FsMatrix::default();
        let mat = if unsafe { (api.FPDFPageObj_GetMatrix)(obj, &mut local) } != 0 {
            FsMatrix::concat(local, parent_matrix)
        } else {
            parent_matrix
        };
        let count = unsafe { (api.FPDFFormObj_CountObjects)(obj) };
        for i in 0..count {
            let child = unsafe { (api.FPDFFormObj_GetObject)(obj, i) };
            if !child.is_null() {
                collect_paths(api, child, mat, out, depth + 1);
            }
        }
        return;
    }
    if kind != FPDF_PAGEOBJ_PATH {
        return;
    }
    let (mut fill_mode, mut stroke) = (0, 0);
    if unsafe { (api.FPDFPath_GetDrawMode)(obj, &mut fill_mode, &mut stroke) } == 0 {
        return;
    }
    let is_filled = fill_mode != 0;
    let is_stroked = stroke != 0;
    if !is_filled && !is_stroked {
        return;
    }
    let (mut l, mut b, mut r, mut t) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    if unsafe { (api.FPDFPageObj_GetBounds)(obj, &mut l, &mut b, &mut r, &mut t) } == 0 {
        return;
    }
    let corners = [
        parent_matrix.apply(f64::from(l), f64::from(b)),
        parent_matrix.apply(f64::from(r), f64::from(b)),
        parent_matrix.apply(f64::from(l), f64::from(t)),
        parent_matrix.apply(f64::from(r), f64::from(t)),
    ];
    let left = corners.iter().map(|p| p.0).fold(f64::INFINITY, f64::min);
    let right = corners.iter().map(|p| p.0).fold(f64::NEG_INFINITY, f64::max);
    let bottom = corners.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
    let top = corners.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max);
    if left.is_finite() && right.is_finite() && bottom.is_finite() && top.is_finite() {
        out.push(PdfPathRect {
            left,
            right,
            bottom,
            top,
            is_filled,
            is_stroked,
        });
    }
}

fn read_pages(api: &PdfiumApi, document: *mut c_void) -> Result<Vec<Page>, String> {
    let count = unsafe { (api.FPDF_GetPageCount)(document) };
    if count <= 0 {
        return Err("PDF 中没有可读取的页面。".to_owned());
    }
    let mut pages = Vec::with_capacity(count as usize);
    let mut fallback_w = 612.0;
    let mut fallback_h = 792.0;
    for i in 0..count {
        let page = unsafe { (api.FPDF_LoadPage)(document, i) };
        if page.is_null() {
            return Err(format!("无法读取 PDF 第 {} 页。", i + 1));
        }
        let result = (|| -> Result<Page, String> {
            let mut width = f64::from(unsafe { (api.FPDF_GetPageWidthF)(page) });
            let mut height = f64::from(unsafe { (api.FPDF_GetPageHeightF)(page) });
            if !(width >= 1.0 && height >= 1.0 && width.is_finite() && height.is_finite()) {
                let mut sz = FsSizeF::default();
                if unsafe { (api.FPDF_GetPageSizeByIndexF)(document, i, &mut sz) } != 0
                    && sz.width >= 1.0
                    && sz.height >= 1.0
                    && sz.width.is_finite()
                    && sz.height.is_finite()
                {
                    width = f64::from(sz.width);
                    height = f64::from(sz.height);
                } else {
                    width = fallback_w;
                    height = fallback_h;
                }
            }
            fallback_w = width;
            fallback_h = height;
            let vw = width.round().max(1.0) as c_int;
            let vh = height.round().max(1.0) as c_int;
            let (mut ox, mut oy) = (0.0, 0.0);
            let (mut rx, mut ry) = (0.0, 0.0);
            let (mut bx, mut by) = (0.0, 0.0);
            unsafe {
                if (api.FPDF_DeviceToPage)(page, 0, 0, vw, vh, 0, 0, 0, &mut ox, &mut oy) == 0
                    || (api.FPDF_DeviceToPage)(page, 0, 0, vw, vh, 0, vw, 0, &mut rx, &mut ry) == 0
                    || (api.FPDF_DeviceToPage)(page, 0, 0, vw, vh, 0, 0, vh, &mut bx, &mut by) == 0
                {
                    return Err("无法转换 PDF 页面坐标。".to_owned());
                }
            }
            Ok(Page {
                width,
                height,
                origin: [ox, oy],
                right: [rx, ry],
                bottom: [bx, by],
            })
        })();
        unsafe { (api.FPDF_ClosePage)(page); }
        pages.push(result?);
    }
    Ok(pages)
}

fn render_size(info: &Page, scale: f64) -> (usize, usize) {
    let max_long_edge = info.width.max(info.height);
    let effective_scale = scale.min(f64::from(MAX_RENDER_LONG_EDGE) / max_long_edge.max(f64::EPSILON));
    let mut width = (info.width * effective_scale).round().max(1.0) as i32;
    let mut height = (info.height * effective_scale).round().max(1.0) as i32;
    if width.max(height) > MAX_RENDER_LONG_EDGE {
        let factor = f64::from(MAX_RENDER_LONG_EDGE) / f64::from(width.max(height));
        width = (f64::from(width) * factor).floor().max(1.0) as i32;
        height = (f64::from(height) * factor).floor().max(1.0) as i32;
    }
    (width as usize, height as usize)
}
