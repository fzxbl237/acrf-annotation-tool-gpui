use std::cmp::Ordering;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering as AtomicOrdering};
use std::time::{Duration, SystemTime};

use serde::Deserialize;
use uuid::Uuid;
use zip::ZipArchive;

#[allow(dead_code)]
pub const GITHUB_OWNER: &str = "fzxbl237";
pub const GITHUB_REPO: &str = "acrf-annotation-tool-gpui";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const RELEASES_PAGE_URL: &str =
    "https://github.com/fzxbl237/acrf-annotation-tool-gpui/releases";
pub const LATEST_RELEASE_API_URL: &str =
    "https://api.github.com/repos/fzxbl237/acrf-annotation-tool-gpui/releases/latest";

const MAX_API_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const MAX_DOWNLOAD_BYTES: u64 = 256 * 1024 * 1024;
const MAX_ZIP_ENTRIES: usize = 2048;
const MAX_ZIP_UNCOMPRESSED_BYTES: u64 = 512 * 1024 * 1024;
const DOWNLOAD_CHUNK_BYTES: usize = 64 * 1024;
const STAGING_ROOT_DIR_NAME: &str = "acrf-updater";
const STALE_STAGING_AGE: Duration = Duration::from_secs(10 * 60);
const DEFAULT_EXE_NAME: &str = "acrf-annotation-tool-gpui.exe";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseAsset {
    pub name: String,
    pub download_url: String,
    pub size: u64,
    pub sha256: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub tag_name: String,
    pub version: String,
    pub name: String,
    pub body: String,
    pub html_url: String,
    pub published_at: String,
    pub asset: ReleaseAsset,
    pub checksum_asset_url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckOutcome {
    UpdateAvailable(ReleaseInfo),
    UpToDate { latest_tag: String },
    NoPublishedRelease,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum DownloadPhase {
    Downloading = 0,
    Verifying = 1,
    Extracting = 2,
}

impl DownloadPhase {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Verifying,
            2 => Self::Extracting,
            _ => Self::Downloading,
        }
    }
}

pub struct UpdateProgress {
    downloaded: AtomicU64,
    total: AtomicU64,
    phase: AtomicU8,
    cancel: AtomicBool,
    done: AtomicBool,
}

impl UpdateProgress {
    pub fn new(expected_total: u64) -> Self {
        Self {
            downloaded: AtomicU64::new(0),
            total: AtomicU64::new(expected_total),
            phase: AtomicU8::new(DownloadPhase::Downloading as u8),
            cancel: AtomicBool::new(false),
            done: AtomicBool::new(false),
        }
    }

    pub fn set_phase(&self, phase: DownloadPhase) {
        self.phase.store(phase as u8, AtomicOrdering::Release);
    }

    pub fn set_total(&self, total: u64) {
        self.total.store(total, AtomicOrdering::Release);
    }

    pub fn add_downloaded(&self, bytes: u64) {
        self.downloaded.fetch_add(bytes, AtomicOrdering::Release);
    }

    pub fn snapshot(&self) -> (u64, u64, DownloadPhase) {
        (
            self.downloaded.load(AtomicOrdering::Acquire),
            self.total.load(AtomicOrdering::Acquire),
            DownloadPhase::from_u8(self.phase.load(AtomicOrdering::Acquire)),
        )
    }

    pub fn request_cancel(&self) {
        self.cancel.store(true, AtomicOrdering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(AtomicOrdering::Acquire)
    }

    pub fn mark_done(&self) {
        self.done.store(true, AtomicOrdering::Release);
    }

    pub fn is_done(&self) -> bool {
        self.done.load(AtomicOrdering::Acquire)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedUpdate {
    pub version: String,
    pub stage_dir: PathBuf,
    pub payload_dir: PathBuf,
    pub exe_name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub prerelease: Option<String>,
}

pub fn normalize_version_str(raw: &str) -> &str {
    let trimmed = raw.trim();
    trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed)
}

pub fn parse_version(raw: &str) -> Option<Version> {
    let cleaned = normalize_version_str(raw);
    if cleaned.is_empty() {
        return None;
    }
    let without_build = cleaned.split('+').next()?.trim();
    let (core, prerelease) = match without_build.split_once('-') {
        Some((c, p)) => {
            let p = p.trim();
            if p.is_empty() {
                return None;
            }
            (c, Some(p.to_owned()))
        }
        None => (without_build, None),
    };
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 2 && parts.len() != 3 {
        return None;
    }
    let parse_num = |s: &str| -> Option<u64> {
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        s.parse::<u64>().ok()
    };
    let major = parse_num(parts[0])?;
    let minor = parse_num(parts[1])?;
    let patch = if parts.len() == 3 {
        parse_num(parts[2])?
    } else {
        0
    };
    Some(Version {
        major,
        minor,
        patch,
        prerelease,
    })
}

fn compare_prerelease(a: &str, b: &str) -> Ordering {
    let mut ia = a.split('.');
    let mut ib = b.split('.');
    loop {
        match (ia.next(), ib.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(sa), Some(sb)) => {
                if sa == sb {
                    continue;
                }
                let a_num = (!sa.is_empty() && sa.bytes().all(|c| c.is_ascii_digit()))
                    .then(|| sa.parse::<u64>().ok())
                    .flatten();
                let b_num = (!sb.is_empty() && sb.bytes().all(|c| c.is_ascii_digit()))
                    .then(|| sb.parse::<u64>().ok())
                    .flatten();
                let ord = match (a_num, b_num) {
                    (Some(na), Some(nb)) => na.cmp(&nb),
                    (Some(_), None) => Ordering::Less,
                    (None, Some(_)) => Ordering::Greater,
                    (None, None) => sa.cmp(sb),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

pub fn compare_versions(a: &Version, b: &Version) -> Ordering {
    let core_ord = (a.major, a.minor, a.patch).cmp(&(b.major, b.minor, b.patch));
    if core_ord != Ordering::Equal {
        return core_ord;
    }
    match (&a.prerelease, &b.prerelease) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(pa), Some(pb)) => compare_prerelease(pa, pb),
    }
}

pub fn is_newer_version(remote: &str, current: &str) -> bool {
    match (parse_version(remote), parse_version(current)) {
        (Some(r), Some(c)) => compare_versions(&r, &c) == Ordering::Greater,
        _ => false,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedUrl {
    pub https: bool,
    pub host: String,
    pub port: u16,
    pub path_and_query: String,
}

pub fn parse_url(url: &str) -> Result<ParsedUrl, String> {
    let trimmed = url.trim();
    if trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(format!("URL 包含非法控制字符：{trimmed}"));
    }
    let lower_prefix = trimmed.get(..8).unwrap_or(trimmed).to_ascii_lowercase();
    let (https, rest, default_port) = if lower_prefix.starts_with("https://") {
        (true, &trimmed[8..], 443u16)
    } else if lower_prefix.starts_with("http://") {
        (false, &trimmed[7..], 80u16)
    } else {
        return Err(format!("不支持的 URL 协议：{trimmed}"));
    };
    let (authority, path_and_query) = match rest.find(['/', '?']) {
        Some(idx) => {
            let suffix = &rest[idx..];
            let path = if suffix.starts_with('?') {
                format!("/{suffix}")
            } else {
                suffix.to_owned()
            };
            (&rest[..idx], path)
        }
        None => (rest, "/".to_owned()),
    };
    let authority = authority.split('#').next().unwrap_or(authority);
    let path_and_query = path_and_query
        .split('#')
        .next()
        .unwrap_or("/")
        .to_owned();
    if authority.is_empty() {
        return Err(format!("URL 缺少主机名：{trimmed}"));
    }
    let (host, port) = if let Some(ipv6_rest) = authority.strip_prefix('[') {
        let Some((h, after)) = ipv6_rest.split_once(']') else {
            return Err(format!("无效的 IPv6 主机地址：{trimmed}"));
        };
        if after.is_empty() {
            (h.to_owned(), default_port)
        } else if let Some(port_str) = after.strip_prefix(':') {
            let port = port_str
                .parse::<u16>()
                .ok()
                .filter(|&p| p > 0)
                .ok_or_else(|| format!("无效的端口号：{trimmed}"))?;
            (h.to_owned(), port)
        } else {
            return Err(format!("无效的主机地址：{trimmed}"));
        }
    } else if let Some((h, port_str)) = authority.rsplit_once(':') {
        let port = port_str
            .parse::<u16>()
            .ok()
            .filter(|&p| p > 0)
            .ok_or_else(|| format!("无效的端口号：{trimmed}"))?;
        (h.to_owned(), port)
    } else {
        (authority.to_owned(), default_port)
    };
    if host.is_empty() {
        return Err(format!("URL 缺少主机名：{trimmed}"));
    }
    Ok(ParsedUrl {
        https,
        host,
        port,
        path_and_query,
    })
}

pub fn validate_github_https_url(url: &str) -> Result<ParsedUrl, String> {
    let parsed = parse_url(url)?;
    if !parsed.https {
        return Err(format!("更新地址必须使用 HTTPS：{url}"));
    }
    let host = parsed.host.to_ascii_lowercase();
    let allowed = host == "api.github.com"
        || host == "github.com"
        || host.ends_with(".githubusercontent.com");
    if !allowed {
        return Err(format!("不受信任的更新来源域名：{host}"));
    }
    Ok(parsed)
}

/// Pure-Rust FIPS 180-4 SHA-256 streaming hasher.
pub struct Sha256 {
    state: [u32; 8],
    bit_len: u64,
    buffer: [u8; 64],
    buffer_len: usize,
}

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256 {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];

    pub fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
                0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
            ],
            bit_len: 0,
            buffer: [0u8; 64],
            buffer_len: 0,
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.bit_len = self.bit_len.wrapping_add((data.len() as u64).wrapping_mul(8));
        if self.buffer_len > 0 {
            let need = 64 - self.buffer_len;
            if data.len() < need {
                self.buffer[self.buffer_len..self.buffer_len + data.len()].copy_from_slice(data);
                self.buffer_len += data.len();
                return;
            }
            self.buffer[self.buffer_len..64].copy_from_slice(&data[..need]);
            let block = self.buffer;
            self.compress(&block);
            self.buffer_len = 0;
            data = &data[need..];
        }
        while data.len() >= 64 {
            let block: &[u8; 64] = data[..64].try_into().unwrap();
            self.compress(block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buffer[..data.len()].copy_from_slice(data);
            self.buffer_len = data.len();
        }
    }

    pub fn finalize_hex(mut self) -> String {
        let bit_len = self.bit_len;
        self.buffer[self.buffer_len] = 0x80;
        self.buffer_len += 1;
        if self.buffer_len > 56 {
            self.buffer[self.buffer_len..64].fill(0);
            let block = self.buffer;
            self.compress(&block);
            self.buffer_len = 0;
        }
        self.buffer[self.buffer_len..56].fill(0);
        self.buffer[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buffer;
        self.compress(&block);

        let mut out = String::with_capacity(64);
        for word in self.state {
            out.push_str(&format!("{word:08x}"));
        }
        out
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(Self::K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }
}

fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn extract_digest_sha256(digest: Option<&str>) -> Option<String> {
    let raw = digest?.trim();
    let hex = raw
        .strip_prefix("sha256:")
        .or_else(|| raw.strip_prefix("SHA256:"))?;
    let hex = hex.trim();
    is_valid_sha256_hex(hex).then(|| hex.to_ascii_lowercase())
}

pub fn parse_sha256_for_asset(text: &str, asset_name: &str) -> Option<String> {
    let target = asset_name.trim().to_ascii_lowercase();
    let mut single_hash = None;
    let mut non_empty_lines = 0usize;
    for raw_line in text.lines() {
        let line = raw_line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        non_empty_lines += 1;
        let mut parts = line.splitn(2, |c: char| c.is_ascii_whitespace());
        let first = parts.next()?.trim();
        if !is_valid_sha256_hex(first) {
            continue;
        }
        match parts.next() {
            Some(rest) => {
                let name = rest.trim().trim_start_matches('*');
                let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
                if base.eq_ignore_ascii_case(&target) {
                    return Some(first.to_ascii_lowercase());
                }
            }
            None => {
                single_hash = Some(first.to_ascii_lowercase());
            }
        }
    }
    if non_empty_lines == 1 {
        single_hash
    } else {
        None
    }
}

#[derive(Deserialize)]
struct RawRelease {
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<RawAsset>,
}

#[derive(Deserialize)]
struct RawAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    digest: Option<String>,
}

fn is_safe_asset_filename(name: &str) -> bool {
    if name.is_empty() || name.contains(['/', '\\', ':', '\0']) {
        return false;
    }
    let mut comps = Path::new(name).components();
    matches!(comps.next(), Some(Component::Normal(_))) && comps.next().is_none()
}

fn is_non_windows_asset(lower: &str) -> bool {
    lower.contains("macos")
        || lower.contains("darwin")
        || lower.contains("linux")
        || lower.contains("ubuntu")
        || lower.contains("arm64")
        || lower.contains("aarch64")
        || lower.contains("source")
        || lower.contains("win32")
        || lower.contains("i686")
        || lower.ends_with(".src.zip")
        || lower.contains("-src-")
}

fn is_windows_x64_hint(lower: &str) -> bool {
    lower.contains("win") || lower.contains("windows") || lower.contains("x64") || lower.contains("x86_64")
}

fn select_windows_asset(assets: &[RawAsset]) -> Option<(&RawAsset, Option<String>)> {
    let valid_name = |a: &&RawAsset| is_safe_asset_filename(&a.name);
    let pick = assets
        .iter()
        .filter(valid_name)
        .find(|a| {
            let lower = a.name.to_ascii_lowercase();
            lower.ends_with(".zip") && is_windows_x64_hint(&lower) && !is_non_windows_asset(&lower)
        })
        .or_else(|| {
            assets.iter().filter(valid_name).find(|a| {
                let lower = a.name.to_ascii_lowercase();
                lower.ends_with(".zip") && !is_non_windows_asset(&lower)
            })
        })
        .or_else(|| {
            assets.iter().filter(valid_name).find(|a| {
                let lower = a.name.to_ascii_lowercase();
                lower.ends_with(".exe") && !is_non_windows_asset(&lower)
            })
        })?;
    let sha = extract_digest_sha256(pick.digest.as_deref());
    Some((pick, sha))
}

fn find_checksum_asset_url(assets: &[RawAsset], asset_name: &str) -> Option<String> {
    let specific = format!("{asset_name}.sha256").to_ascii_lowercase();
    assets
        .iter()
        .find(|a| a.name.to_ascii_lowercase() == specific)
        .or_else(|| {
            assets
                .iter()
                .find(|a| a.name.eq_ignore_ascii_case("sha256sums.txt"))
        })
        .map(|a| a.browser_download_url.clone())
}

pub fn parse_release_json(json: &str) -> Result<ReleaseInfo, String> {
    let raw: RawRelease =
        serde_json::from_str(json).map_err(|e| format!("解析 GitHub Release 信息失败：{e}"))?;
    if raw.draft {
        return Err("最新版本仍为草稿状态，暂不可更新。".to_owned());
    }
    let version = normalize_version_str(&raw.tag_name).to_owned();
    if parse_version(&version).is_none() {
        return Err(format!("无法解析远端版本号：{}", raw.tag_name));
    }
    let (asset, sha256) = select_windows_asset(&raw.assets)
        .ok_or_else(|| format!("版本 {} 中未找到可用的 Windows 更新包（.zip / .exe）。", raw.tag_name))?;
    validate_github_https_url(&asset.browser_download_url)?;
    let checksum_asset_url = match find_checksum_asset_url(&raw.assets, &asset.name) {
        Some(u) => {
            validate_github_https_url(&u)?;
            Some(u)
        }
        None => None,
    };
    Ok(ReleaseInfo {
        tag_name: raw.tag_name,
        version,
        name: raw.name.unwrap_or_default(),
        body: raw.body.unwrap_or_default(),
        html_url: raw
            .html_url
            .filter(|u| !u.trim().is_empty())
            .unwrap_or_else(|| RELEASES_PAGE_URL.to_owned()),
        published_at: raw.published_at.unwrap_or_default(),
        asset: ReleaseAsset {
            name: asset.name.clone(),
            download_url: asset.browser_download_url.clone(),
            size: asset.size,
            sha256,
        },
        checksum_asset_url,
    })
}

pub fn check_for_updates() -> Result<CheckOutcome, String> {
    let headers = [
        "Accept: application/vnd.github+json".to_owned(),
        "X-GitHub-Api-Version: 2022-11-28".to_owned(),
    ];
    let (status, body) = http_get_bytes(
        LATEST_RELEASE_API_URL,
        &headers,
        (10_000, 15_000, 15_000, 20_000),
        MAX_API_RESPONSE_BYTES,
    )?;
    match status {
        404 => return Ok(CheckOutcome::NoPublishedRelease),
        403 | 429 => {
            return Err("GitHub API 请求频率受限，请稍后重试或直接打开发布页下载。".to_owned());
        }
        200..=299 => {}
        other => {
            return Err(format!("检查更新失败，GitHub 返回 HTTP {other}。"));
        }
    }
    let text = String::from_utf8(body).map_err(|e| format!("响应编码无效：{e}"))?;
    let info = parse_release_json(&text)?;
    if is_newer_version(&info.version, CURRENT_VERSION) {
        Ok(CheckOutcome::UpdateAvailable(info))
    } else {
        Ok(CheckOutcome::UpToDate {
            latest_tag: info.tag_name,
        })
    }
}

pub fn download_and_stage_update(
    release: &ReleaseInfo,
    progress: &UpdateProgress,
) -> Result<StagedUpdate, String> {
    let current_exe =
        std::env::current_exe().map_err(|e| format!("无法获取当前程序路径：{e}"))?;
    let current_exe_name = current_exe
        .file_name()
        .and_then(|n| n.to_str())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| DEFAULT_EXE_NAME.to_owned());

    let stage_root = std::env::temp_dir().join(STAGING_ROOT_DIR_NAME);
    let safe_ver: String = release
        .version
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' })
        .collect();
    let stage_dir = stage_root.join(format!("{safe_ver}-{}", Uuid::new_v4().simple()));
    let download_dir = stage_dir.join("download");
    let payload_dir = stage_dir.join("payload");
    fs::create_dir_all(&download_dir).map_err(|e| format!("创建临时下载目录失败：{e}"))?;
    fs::create_dir_all(&payload_dir).map_err(|e| format!("创建临时解压目录失败：{e}"))?;

    let result = (|| -> Result<StagedUpdate, String> {
        if !is_safe_asset_filename(&release.asset.name) {
            return Err("更新包文件名不安全，已拒绝下载。".to_owned());
        }
        validate_github_https_url(&release.asset.download_url)?;
        if let Some(checksum_url) = release.checksum_asset_url.as_deref() {
            validate_github_https_url(checksum_url)?;
        }
        let lower_name = release.asset.name.to_ascii_lowercase();
        let local_archive_name = if lower_name.ends_with(".zip") {
            "update.zip"
        } else if lower_name.ends_with(".exe") {
            "update.exe"
        } else {
            return Err(format!("不支持的更新包格式：{}", release.asset.name));
        };
        let archive_path = download_dir.join(local_archive_name);
        let actual_sha = http_download_to_file(
            &release.asset.download_url,
            &archive_path,
            release.asset.size,
            progress,
        )?;
        if progress.is_cancelled() {
            return Err("已取消下载。".to_owned());
        }

        progress.set_phase(DownloadPhase::Verifying);
        let expected_sha = if let Some(sha) = release.asset.sha256.clone() {
            Some(sha)
        } else if let Some(checksum_url) = release.checksum_asset_url.as_deref() {
            let headers = ["Accept: text/plain, */*".to_owned()];
            let (status, bytes) = http_get_bytes(
                checksum_url,
                &headers,
                (10_000, 15_000, 15_000, 20_000),
                256 * 1024,
            )
            .map_err(|e| format!("获取 SHA-256 校验文件失败：{e}"))?;
            if !(200..=299).contains(&status) {
                return Err(format!("获取 SHA-256 校验文件失败（HTTP {status}）。"));
            }
            let text = String::from_utf8_lossy(&bytes);
            let parsed_hash = parse_sha256_for_asset(&text, &release.asset.name)
                .ok_or_else(|| "校验文件中未找到匹配的 SHA-256 摘要，已取消安装。".to_owned())?;
            Some(parsed_hash)
        } else {
            None
        };

        if let Some(expected) = expected_sha {
            if !actual_sha.eq_ignore_ascii_case(&expected) {
                return Err("下载文件 SHA-256 校验失败，文件可能已损坏，请重试。".to_owned());
            }
        }

        if progress.is_cancelled() {
            return Err("已取消下载。".to_owned());
        }

        progress.set_phase(DownloadPhase::Extracting);
        let exe_name = if lower_name.ends_with(".zip") {
            extract_zip_to_payload(&archive_path, &payload_dir, &current_exe_name)?
        } else {
            let dst = payload_dir.join(&current_exe_name);
            fs::copy(&archive_path, &dst).map_err(|e| format!("复制更新程序失败：{e}"))?;
            current_exe_name.clone()
        };

        Ok(StagedUpdate {
            version: release.version.clone(),
            stage_dir: stage_dir.clone(),
            payload_dir,
            exe_name,
        })
    })();

    if result.is_err() {
        let _ = fs::remove_dir_all(&stage_dir);
    }
    result
}

/// Extract a ZIP update archive into `payload_dir`, rejecting path traversal
/// and stripping a single shared top-level directory (e.g. `aCRF-Annotation-Tool/`).
pub fn extract_zip_to_payload(
    archive_path: &Path,
    payload_dir: &Path,
    preferred_exe_name: &str,
) -> Result<String, String> {
    fs::create_dir_all(payload_dir).map_err(|e| format!("创建解压目录失败：{e}"))?;
    let file = File::open(archive_path).map_err(|e| format!("无法打开更新包：{e}"))?;
    let mut archive =
        ZipArchive::new(file).map_err(|e| format!("更新包不是有效的 ZIP 文件：{e}"))?;
    if archive.len() > MAX_ZIP_ENTRIES {
        return Err("更新包条目数量异常超出限制，已拒绝解压。".to_owned());
    }

    let mut file_paths: Vec<PathBuf> = Vec::new();
    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| format!("读取压缩包条目失败：{e}"))?;
        if entry.is_symlink() {
            return Err("更新包包含符号链接，已拒绝解压。".to_owned());
        }
        let Some(enclosed) = entry.enclosed_name() else {
            return Err("更新包包含不安全路径，已拒绝解压。".to_owned());
        };
        if !entry.is_dir() {
            file_paths.push(enclosed);
        }
    }
    if file_paths.is_empty() {
        return Err("更新包为空，未包含可安装文件。".to_owned());
    }

    let strip_prefix: Option<std::ffi::OsString> = {
        let mut common: Option<std::ffi::OsString> = None;
        let mut all_nested = true;
        for p in &file_paths {
            let mut comps = p.components();
            let Some(Component::Normal(first)) = comps.next() else {
                all_nested = false;
                break;
            };
            if comps.next().is_none() {
                all_nested = false;
                break;
            }
            match &common {
                None => common = Some(first.to_os_string()),
                Some(existing) if existing != first => {
                    all_nested = false;
                    break;
                }
                _ => {}
            }
        }
        if all_nested { common } else { None }
    };

    let mut total_uncompressed: u64 = 0;
    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| format!("读取压缩包条目失败：{e}"))?;
        if entry.is_dir() {
            continue;
        }
        let Some(enclosed) = entry.enclosed_name() else {
            return Err("更新包包含不安全路径，已拒绝解压。".to_owned());
        };
        let rel = match strip_prefix.as_deref() {
            Some(prefix) => enclosed.strip_prefix(prefix).unwrap_or(&enclosed),
            None => enclosed.as_path(),
        };
        if rel.as_os_str().is_empty() {
            continue;
        }
        let out_path = payload_dir.join(rel);
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("创建解压子目录失败：{e}"))?;
        }
        let remaining_budget = MAX_ZIP_UNCOMPRESSED_BYTES.saturating_sub(total_uncompressed);
        if remaining_budget == 0 {
            return Err("更新包解压体积超出安全限制，已中止。".to_owned());
        }
        let mut limited = entry.take(remaining_budget + 1);
        let mut out_file =
            File::create(&out_path).map_err(|e| format!("写入更新文件失败：{e}"))?;
        let copied = io::copy(&mut limited, &mut out_file)
            .map_err(|e| format!("解压更新文件失败：{e}"))?;
        if copied > remaining_budget {
            drop(out_file);
            let _ = fs::remove_file(&out_path);
            return Err("更新包解压体积超出安全限制，已中止。".to_owned());
        }
        total_uncompressed = total_uncompressed.saturating_add(copied);
    }

    if payload_dir.join(preferred_exe_name).is_file() {
        Ok(preferred_exe_name.to_owned())
    } else if payload_dir.join(DEFAULT_EXE_NAME).is_file() {
        Ok(DEFAULT_EXE_NAME.to_owned())
    } else {
        Err(format!(
            "更新包中未找到主程序（{} 或 {}）。",
            preferred_exe_name, DEFAULT_EXE_NAME
        ))
    }
}

pub fn check_install_dir_writable() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("无法获取当前程序路径：{e}"))?;
    let dir = exe
        .parent()
        .ok_or_else(|| "无法获取当前程序所在目录。".to_owned())?
        .to_path_buf();
    let probe = dir.join(format!(".acrf-update-write-test.{}", std::process::id()));
    match OpenOptionsProbe::create_and_remove(&probe) {
        Ok(()) => Ok(dir),
        Err(err) => Err(format!(
            "当前安装目录没有写入权限（{}）：{err}。请将程序移动到可写目录，或前往发布页手动下载覆盖。",
            dir.display()
        )),
    }
}

struct OpenOptionsProbe;

impl OpenOptionsProbe {
    fn create_and_remove(path: &Path) -> io::Result<()> {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(path)?;
        f.write_all(b"ok")?;
        drop(f);
        let _ = fs::remove_file(path);
        Ok(())
    }
}

pub fn cleanup_stale_staging_dirs() {
    let root = std::env::temp_dir().join(STAGING_ROOT_DIR_NAME);
    let Ok(entries) = fs::read_dir(&root) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let is_stale = meta
            .modified()
            .ok()
            .and_then(|t| now.duration_since(t).ok())
            .is_some_and(|age| age > STALE_STAGING_AGE);
        if is_stale {
            let _ = if meta.is_dir() {
                fs::remove_dir_all(&path)
            } else {
                fs::remove_file(&path)
            };
        }
    }
}

pub fn build_apply_script() -> &'static str {
    r#"param(
    [Parameter(Mandatory = $true)][int]$TargetPid,
    [Parameter(Mandatory = $true)][string]$SourceDir,
    [Parameter(Mandatory = $true)][string]$TargetDir,
    [Parameter(Mandatory = $true)][string]$ExeName,
    [Parameter(Mandatory = $true)][string]$StageDir
)

$ErrorActionPreference = 'Stop'
$logPath = Join-Path $StageDir 'update-error.log'
$backupRoot = Join-Path $StageDir 'backup'
$targetExe = Join-Path $TargetDir $ExeName
$backups = New-Object System.Collections.Generic.List[object]

try {
    # Wait for running app process to exit (up to 30 seconds).
    $deadline = (Get-Date).AddSeconds(30)
    $exited = $false
    while ((Get-Date) -lt $deadline) {
        $proc = Get-Process -Id $TargetPid -ErrorAction SilentlyContinue
        if ($null -eq $proc) {
            $exited = $true
            break
        }
        Start-Sleep -Milliseconds 200
    }
    if (-not $exited) {
        throw "等待主程序退出超时（PID $TargetPid 仍在运行），已取消替换。"
    }
    Start-Sleep -Milliseconds 300

    [System.IO.Directory]::CreateDirectory($backupRoot) | Out-Null

    # Copy all staged files into the installation directory with full per-file backup & retry.
    $srcRoot = [System.IO.Path]::GetFullPath($SourceDir)
    if (-not $srcRoot.EndsWith('\') -and -not $srcRoot.EndsWith('/')) {
        $srcRoot = "$srcRoot\"
    }
    $files = Get-ChildItem -LiteralPath $SourceDir -Recurse -File
    foreach ($file in $files) {
        $full = [System.IO.Path]::GetFullPath($file.FullName)
        if (-not $full.StartsWith($srcRoot, [System.StringComparison]::OrdinalIgnoreCase)) {
            throw "更新源文件超出暂存目录：$full"
        }
        $rel = $full.Substring($srcRoot.Length)
        $dest = Join-Path $TargetDir $rel
        $destParent = Split-Path -Parent $dest
        if (-not [string]::IsNullOrEmpty($destParent)) {
            [System.IO.Directory]::CreateDirectory($destParent) | Out-Null
        }

        if (Test-Path -LiteralPath $dest) {
            $backupPath = Join-Path $backupRoot $rel
            $backupParent = Split-Path -Parent $backupPath
            if (-not [string]::IsNullOrEmpty($backupParent)) {
                [System.IO.Directory]::CreateDirectory($backupParent) | Out-Null
            }
            $backedUp = $false
            for ($attempt = 0; $attempt -lt 15; $attempt++) {
                try {
                    [System.IO.File]::Copy($dest, $backupPath, $true)
                    $backedUp = $true
                    break
                } catch {
                    Start-Sleep -Milliseconds 300
                }
            }
            if (-not $backedUp) {
                throw "无法备份原文件 $dest"
            }
            $backups.Add(@{ Dest = $dest; Backup = $backupPath; Existed = $true })
        } else {
            $backups.Add(@{ Dest = $dest; Backup = $null; Existed = $false })
        }

        $copied = $false
        $lastErr = $null
        for ($attempt = 0; $attempt -lt 15; $attempt++) {
            try {
                [System.IO.File]::Copy($full, $dest, $true)
                $copied = $true
                break
            } catch {
                $lastErr = $_
                Start-Sleep -Milliseconds 300
            }
        }
        if (-not $copied) {
            throw "无法覆盖文件 $dest : $lastErr"
        }
    }

    Start-Process -FilePath $targetExe -WorkingDirectory $TargetDir | Out-Null
    try {
        Remove-Item -LiteralPath $StageDir -Recurse -Force
    } catch {}
} catch {
    # Roll back every modified/created file so no partial upgrade remains.
    for ($i = $backups.Count - 1; $i -ge 0; $i--) {
        $entry = $backups[$i]
        try {
            if ($entry.Existed -and (Test-Path -LiteralPath $entry.Backup)) {
                [System.IO.File]::Copy($entry.Backup, $entry.Dest, $true)
            } elseif (-not $entry.Existed -and (Test-Path -LiteralPath $entry.Dest)) {
                Remove-Item -LiteralPath $entry.Dest -Force -ErrorAction SilentlyContinue
            }
        } catch {}
    }
    $errMsg = $_.Exception.Message
    try {
        Set-Content -LiteralPath $logPath -Value "$(Get-Date -Format 'o')`r`n$errMsg" -Encoding UTF8
    } catch {}
    try {
        $shell = New-Object -ComObject WScript.Shell
        $shell.Popup("自动更新失败：$errMsg`r`n`r`n已尝试回滚。详细日志：$logPath", 0, "aCRF 注释工具 - 更新失败", 16) | Out-Null
    } catch {}
}
"#
}

#[cfg(target_os = "windows")]
pub fn launch_updater_helper(staged: &StagedUpdate) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let target_dir = check_install_dir_writable()?;
    let script_path = staged.stage_dir.join("apply-update.ps1");
    let mut script_bytes = Vec::with_capacity(build_apply_script().len() + 3);
    script_bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    script_bytes.extend_from_slice(build_apply_script().as_bytes());
    fs::write(&script_path, script_bytes).map_err(|e| format!("写入更新脚本失败：{e}"))?;

    let sys_root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let powershell_exe = sys_root
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");

    let pid = std::process::id().to_string();
    Command::new(powershell_exe)
        .args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-WindowStyle",
            "Hidden",
            "-File",
        ])
        .arg(&script_path)
        .arg("-TargetPid")
        .arg(&pid)
        .arg("-SourceDir")
        .arg(&staged.payload_dir)
        .arg("-TargetDir")
        .arg(&target_dir)
        .arg("-ExeName")
        .arg(&staged.exe_name)
        .arg("-StageDir")
        .arg(&staged.stage_dir)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("启动更新助手失败：{e}"))?;
    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub fn launch_updater_helper(_staged: &StagedUpdate) -> Result<(), String> {
    Err("当前仅支持 Windows 自动更新。".to_owned())
}

#[cfg(target_os = "windows")]
fn http_get_bytes(
    url: &str,
    headers: &[String],
    timeouts: (i32, i32, i32, i32),
    max_bytes: usize,
) -> Result<(u32, Vec<u8>), String> {
    winhttp::get_bytes(url, headers, timeouts, max_bytes)
}

#[cfg(not(target_os = "windows"))]
fn http_get_bytes(
    _url: &str,
    _headers: &[String],
    _timeouts: (i32, i32, i32, i32),
    _max_bytes: usize,
) -> Result<(u32, Vec<u8>), String> {
    Err("当前仅支持 Windows 自动更新。".to_owned())
}

#[cfg(target_os = "windows")]
fn http_download_to_file(
    url: &str,
    dest_path: &Path,
    expected_size: u64,
    progress: &UpdateProgress,
) -> Result<String, String> {
    winhttp::download_to_file(url, dest_path, expected_size, progress)
}

#[cfg(not(target_os = "windows"))]
fn http_download_to_file(
    _url: &str,
    _dest_path: &Path,
    _expected_size: u64,
    _progress: &UpdateProgress,
) -> Result<String, String> {
    Err("当前仅支持 Windows 自动更新。".to_owned())
}

#[cfg(target_os = "windows")]
mod winhttp {
    use std::ffi::{c_int, c_ulong, c_void};
    use std::fs::{self, File};
    use std::io::{self, Write};
    use std::path::Path;
    use std::ptr;
    use std::sync::OnceLock;

    use libloading::Library;

    use super::{
        CURRENT_VERSION, DOWNLOAD_CHUNK_BYTES, GITHUB_REPO, Sha256, UpdateProgress, parse_url,
    };

    const WINHTTP_ACCESS_TYPE_DEFAULT_PROXY: u32 = 0;
    const WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY: u32 = 4;
    const WINHTTP_FLAG_SECURE: u32 = 0x0080_0000;
    const WINHTTP_ADDREQ_FLAG_ADD: u32 = 0x2000_0000;
    const WINHTTP_QUERY_CONTENT_LENGTH: u32 = 5;
    const WINHTTP_QUERY_STATUS_CODE: u32 = 19;
    const WINHTTP_QUERY_FLAG_NUMBER: u32 = 0x2000_0000;

    const ERROR_INVALID_PARAMETER: i32 = 87;
    const ERROR_WINHTTP_TIMEOUT: i32 = 12002;
    const ERROR_WINHTTP_NAME_NOT_RESOLVED: i32 = 12007;
    const ERROR_WINHTTP_CANNOT_CONNECT: i32 = 12029;
    const ERROR_WINHTTP_SECURE_FAILURE: i32 = 12175;

    static WINHTTP_API: OnceLock<Result<WinHttpApi, String>> = OnceLock::new();

    #[allow(non_snake_case)]
    struct WinHttpApi {
        _lib: Library,
        WinHttpOpen: unsafe extern "system" fn(
            psz_agent_w: *const u16,
            dw_access_type: u32,
            psz_proxy_w: *const u16,
            psz_proxy_bypass_w: *const u16,
            dw_flags: u32,
        ) -> *mut c_void,
        WinHttpSetTimeouts: unsafe extern "system" fn(
            h_internet: *mut c_void,
            n_resolve_timeout: c_int,
            n_connect_timeout: c_int,
            n_send_timeout: c_int,
            n_receive_timeout: c_int,
        ) -> c_int,
        WinHttpConnect: unsafe extern "system" fn(
            h_session: *mut c_void,
            pswz_server_name: *const u16,
            n_server_port: u16,
            dw_reserved: u32,
        ) -> *mut c_void,
        WinHttpOpenRequest: unsafe extern "system" fn(
            h_connect: *mut c_void,
            pwsz_verb: *const u16,
            pwsz_object_name: *const u16,
            pwsz_version: *const u16,
            pwsz_referrer: *const u16,
            ppwsz_accept_types: *const *const u16,
            dw_flags: u32,
        ) -> *mut c_void,
        WinHttpAddRequestHeaders: unsafe extern "system" fn(
            h_request: *mut c_void,
            lpsz_headers: *const u16,
            dw_headers_length: u32,
            dw_modifiers: u32,
        ) -> c_int,
        WinHttpSendRequest: unsafe extern "system" fn(
            h_request: *mut c_void,
            lpsz_headers: *const u16,
            dw_headers_length: u32,
            lp_optional: *mut c_void,
            dw_optional_length: u32,
            dw_total_length: u32,
            dw_context: usize,
        ) -> c_int,
        WinHttpReceiveResponse: unsafe extern "system" fn(
            h_request: *mut c_void,
            lp_reserved: *mut c_void,
        ) -> c_int,
        WinHttpQueryHeaders: unsafe extern "system" fn(
            h_request: *mut c_void,
            dw_info_level: u32,
            pwsz_name: *const u16,
            lp_buffer: *mut c_void,
            lpdw_buffer_length: *mut u32,
            lpdw_index: *mut u32,
        ) -> c_int,
        WinHttpReadData: unsafe extern "system" fn(
            h_request: *mut c_void,
            lp_buffer: *mut c_void,
            dw_number_of_bytes_to_read: u32,
            lpdw_number_of_bytes_read: *mut u32,
        ) -> c_int,
        WinHttpCloseHandle: unsafe extern "system" fn(h_internet: *mut c_void) -> c_int,
    }

    struct WinHttpHandle<'a> {
        api: &'a WinHttpApi,
        raw: *mut c_void,
    }

    impl<'a> WinHttpHandle<'a> {
        fn new(api: &'a WinHttpApi, raw: *mut c_void) -> Result<Self, String> {
            if raw.is_null() {
                Err(last_winhttp_error())
            } else {
                Ok(Self { api, raw })
            }
        }
    }

    impl Drop for WinHttpHandle<'_> {
        fn drop(&mut self) {
            if !self.raw.is_null() {
                unsafe {
                    (self.api.WinHttpCloseHandle)(self.raw);
                }
            }
        }
    }

    fn load_api() -> Result<&'static WinHttpApi, String> {
        WINHTTP_API
            .get_or_init(|| unsafe {
                let lib: Library = libloading::os::windows::Library::load_with_flags(
                    "winhttp.dll",
                    libloading::os::windows::LOAD_LIBRARY_SEARCH_SYSTEM32,
                )
                .map_err(|e| format!("无法加载系统网络组件 winhttp.dll：{e}"))?
                .into();
                macro_rules! sym {
                    ($name:ident) => {
                        *lib.get(concat!(stringify!($name), "\0").as_bytes())
                            .map_err(|e| format!("winhttp.dll 缺少函数 {}：{e}", stringify!($name)))?
                    };
                }
                Ok(WinHttpApi {
                    WinHttpOpen: sym!(WinHttpOpen),
                    WinHttpSetTimeouts: sym!(WinHttpSetTimeouts),
                    WinHttpConnect: sym!(WinHttpConnect),
                    WinHttpOpenRequest: sym!(WinHttpOpenRequest),
                    WinHttpAddRequestHeaders: sym!(WinHttpAddRequestHeaders),
                    WinHttpSendRequest: sym!(WinHttpSendRequest),
                    WinHttpReceiveResponse: sym!(WinHttpReceiveResponse),
                    WinHttpQueryHeaders: sym!(WinHttpQueryHeaders),
                    WinHttpReadData: sym!(WinHttpReadData),
                    WinHttpCloseHandle: sym!(WinHttpCloseHandle),
                    _lib: lib,
                })
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn format_winhttp_code(code: i32) -> String {
        match code {
            ERROR_WINHTTP_TIMEOUT => "网络连接超时，请检查网络或代理设置。".to_owned(),
            ERROR_WINHTTP_NAME_NOT_RESOLVED => "无法解析 GitHub 服务器域名，请检查网络连接。".to_owned(),
            ERROR_WINHTTP_CANNOT_CONNECT => "无法连接到 GitHub 服务器，请检查网络或代理设置。".to_owned(),
            ERROR_WINHTTP_SECURE_FAILURE => "TLS/SSL 安全连接失败，请检查系统时间或证书设置。".to_owned(),
            _ => format!("网络请求失败（WinHTTP 错误码 {code}）。"),
        }
    }

    fn last_winhttp_error() -> String {
        let code = io::Error::last_os_error().raw_os_error().unwrap_or(0);
        format_winhttp_code(code)
    }

    // Field order matters: Rust drops fields top-to-bottom (child handles before parents).
    struct OpenRequest<'a> {
        request: WinHttpHandle<'a>,
        _connect: WinHttpHandle<'a>,
        _session: WinHttpHandle<'a>,
        api: &'a WinHttpApi,
    }

    fn send_get_request<'a>(
        api: &'a WinHttpApi,
        url: &str,
        headers: &[String],
        timeouts: (i32, i32, i32, i32),
    ) -> Result<OpenRequest<'a>, String> {
        let parsed = parse_url(url)?;
        let ua = to_wide(&format!("{GITHUB_REPO}/{CURRENT_VERSION}"));

        let raw_session = unsafe {
            (api.WinHttpOpen)(
                ua.as_ptr(),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                ptr::null(),
                ptr::null(),
                0,
            )
        };
        let raw_session = if raw_session.is_null()
            && io::Error::last_os_error().raw_os_error() == Some(ERROR_INVALID_PARAMETER)
        {
            unsafe {
                (api.WinHttpOpen)(
                    ua.as_ptr(),
                    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                    ptr::null(),
                    ptr::null(),
                    0,
                )
            }
        } else {
            raw_session
        };
        let session = WinHttpHandle::new(api, raw_session)?;

        let timeouts_ok = unsafe {
            (api.WinHttpSetTimeouts)(
                session.raw,
                timeouts.0,
                timeouts.1,
                timeouts.2,
                timeouts.3,
            )
        };
        if timeouts_ok == 0 {
            return Err(last_winhttp_error());
        }

        let host_w = to_wide(&parsed.host);
        let connect = WinHttpHandle::new(
            api,
            unsafe { (api.WinHttpConnect)(session.raw, host_w.as_ptr(), parsed.port, 0) },
        )?;

        let verb_w = to_wide("GET");
        let path_w = to_wide(&parsed.path_and_query);
        let flags = if parsed.https { WINHTTP_FLAG_SECURE } else { 0 };
        let request = WinHttpHandle::new(
            api,
            unsafe {
                (api.WinHttpOpenRequest)(
                    connect.raw,
                    verb_w.as_ptr(),
                    path_w.as_ptr(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    flags,
                )
            },
        )?;

        if !headers.is_empty() {
            let joined = format!("{}\r\n", headers.join("\r\n"));
            let headers_w = to_wide(&joined);
            let ok = unsafe {
                (api.WinHttpAddRequestHeaders)(
                    request.raw,
                    headers_w.as_ptr(),
                    u32::MAX,
                    WINHTTP_ADDREQ_FLAG_ADD,
                )
            };
            if ok == 0 {
                return Err(last_winhttp_error());
            }
        }

        let sent = unsafe {
            (api.WinHttpSendRequest)(request.raw, ptr::null(), 0, ptr::null_mut(), 0, 0, 0)
        };
        if sent == 0 {
            return Err(last_winhttp_error());
        }
        let received = unsafe { (api.WinHttpReceiveResponse)(request.raw, ptr::null_mut()) };
        if received == 0 {
            return Err(last_winhttp_error());
        }

        Ok(OpenRequest {
            _session: session,
            _connect: connect,
            request,
            api,
        })
    }

    fn query_status_code(req: &OpenRequest<'_>) -> Result<u32, String> {
        let mut status: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        let mut index: u32 = 0;
        let ok = unsafe {
            (req.api.WinHttpQueryHeaders)(
                req.request.raw,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                ptr::null(),
                (&mut status as *mut u32).cast::<c_void>(),
                &mut size,
                &mut index,
            )
        };
        if ok == 0 {
            return Err(last_winhttp_error());
        }
        Ok(status)
    }

    fn query_content_length(req: &OpenRequest<'_>) -> Option<u64> {
        let mut buf = [0u16; 64];
        let mut size = (buf.len() * std::mem::size_of::<u16>()) as u32;
        let mut index: u32 = 0;
        let ok = unsafe {
            (req.api.WinHttpQueryHeaders)(
                req.request.raw,
                WINHTTP_QUERY_CONTENT_LENGTH,
                ptr::null(),
                buf.as_mut_ptr().cast::<c_void>(),
                &mut size,
                &mut index,
            )
        };
        if ok == 0 {
            return None;
        }
        let len = (size as usize) / std::mem::size_of::<u16>();
        let text = String::from_utf16_lossy(&buf[..len.min(buf.len())]);
        text.trim().trim_end_matches('\0').parse::<u64>().ok()
    }

    pub fn get_bytes(
        url: &str,
        headers: &[String],
        timeouts: (i32, i32, i32, i32),
        max_bytes: usize,
    ) -> Result<(u32, Vec<u8>), String> {
        let api = load_api()?;
        let req = send_get_request(api, url, headers, timeouts)?;
        let status = query_status_code(&req)?;
        let mut out = Vec::new();
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            let mut read: c_ulong = 0;
            let ok = unsafe {
                (api.WinHttpReadData)(
                    req.request.raw,
                    buf.as_mut_ptr().cast::<c_void>(),
                    buf.len() as u32,
                    &mut read,
                )
            };
            if ok == 0 {
                return Err(last_winhttp_error());
            }
            if read == 0 {
                break;
            }
            let n = read as usize;
            if out.len().saturating_add(n) > max_bytes {
                return Err("服务器响应体积超出限制。".to_owned());
            }
            out.extend_from_slice(&buf[..n]);
        }
        Ok((status, out))
    }

    pub fn download_to_file(
        url: &str,
        dest_path: &Path,
        expected_size: u64,
        progress: &UpdateProgress,
    ) -> Result<String, String> {
        let api = load_api()?;
        let headers = ["Accept: */*".to_owned()];
        let req = send_get_request(api, url, &headers, (15_000, 20_000, 30_000, 60_000))?;
        let status = query_status_code(&req)?;
        if !(200..=299).contains(&status) {
            return Err(format!("下载更新包失败，服务器返回 HTTP {status}。"));
        }

        let content_length = query_content_length(&req).filter(|&len| len > 0);
        if let Some(len) = content_length {
            if len > super::MAX_DOWNLOAD_BYTES {
                return Err("更新包体积超出安全上限，已中止下载。".to_owned());
            }
            progress.set_total(len);
        } else if expected_size > 0 {
            progress.set_total(expected_size);
        }

        let mut file = File::create(dest_path).map_err(|e| format!("创建临时文件失败：{e}"))?;
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; DOWNLOAD_CHUNK_BYTES];
        let mut total_written: u64 = 0;
        loop {
            if progress.is_cancelled() {
                drop(file);
                let _ = fs::remove_file(dest_path);
                return Err("已取消下载。".to_owned());
            }
            let mut read: c_ulong = 0;
            let ok = unsafe {
                (api.WinHttpReadData)(
                    req.request.raw,
                    buf.as_mut_ptr().cast::<c_void>(),
                    buf.len() as u32,
                    &mut read,
                )
            };
            if ok == 0 {
                drop(file);
                let _ = fs::remove_file(dest_path);
                return Err(last_winhttp_error());
            }
            if read == 0 {
                break;
            }
            total_written = total_written.saturating_add(read as u64);
            if total_written > super::MAX_DOWNLOAD_BYTES {
                drop(file);
                let _ = fs::remove_file(dest_path);
                return Err("更新包体积超出安全上限，已中止下载。".to_owned());
            }
            let chunk = &buf[..read as usize];
            if let Err(e) = file.write_all(chunk) {
                drop(file);
                let _ = fs::remove_file(dest_path);
                return Err(format!("写入下载文件失败：{e}"));
            }
            hasher.update(chunk);
            progress.add_downloaded(read as u64);
        }
        if let Some(expected_len) = content_length
            && total_written != expected_len
        {
            drop(file);
            let _ = fs::remove_file(dest_path);
            return Err("下载文件不完整（与服务器声明大小不一致），请重试。".to_owned());
        }
        file.flush().map_err(|e| format!("刷新下载文件失败：{e}"))?;
        Ok(hasher.finalize_hex())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    #[test]
    fn semver_parsing_and_comparison() {
        assert!(is_newer_version("v0.0.2", "0.0.1"));
        assert!(is_newer_version("0.1.0", "v0.0.9"));
        assert!(is_newer_version("1.0", "0.9.9"));
        assert!(is_newer_version("1.0.0", "1.0.0-beta.1"));
        assert!(is_newer_version("1.0.0-beta.10", "1.0.0-beta.2"));
        assert!(is_newer_version("1.0.0-rc.1", "1.0.0-beta.99"));
        assert!(!is_newer_version("0.0.1", "0.0.1"));
        assert!(!is_newer_version("v0.0.1+build.123", "0.0.1"));
        assert!(!is_newer_version("0.0.1-alpha", "0.0.1"));
        assert!(!is_newer_version("not-a-version", "0.0.1"));
        assert_eq!(parse_version("v1.2.3-rc.1+abc").unwrap().patch, 3);
    }

    #[test]
    fn url_parsing_handles_https_http_ports_and_rejects_bad_schemes() {
        let u = parse_url("https://api.github.com/repos/a/b/releases/latest?per_page=1#top")
            .unwrap();
        assert!(u.https);
        assert_eq!(u.host, "api.github.com");
        assert_eq!(u.port, 443);
        assert_eq!(u.path_and_query, "/repos/a/b/releases/latest?per_page=1");

        let u2 = parse_url("http://localhost:8080/file.zip").unwrap();
        assert!(!u2.https);
        assert_eq!(u2.host, "localhost");
        assert_eq!(u2.port, 8080);
        assert_eq!(u2.path_and_query, "/file.zip");

        let u3 = parse_url("https://example.com").unwrap();
        assert_eq!(u3.path_and_query, "/");

        assert!(parse_url("ftp://example.com/a").is_err());
        assert!(parse_url("https:///missing-host").is_err());
    }

    #[test]
    fn sha256_matches_nist_vectors() {
        let h_empty = Sha256::new().finalize_hex();
        assert_eq!(
            h_empty,
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        let mut h_abc = Sha256::new();
        h_abc.update(b"abc");
        assert_eq!(
            h_abc.finalize_hex(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let mut h_long = Sha256::new();
        h_long.update(b"abcdbcdecdefdefgefghfghighij");
        h_long.update(b"hijkijkljklmklmnlmnomnopnopq");
        assert_eq!(
            h_long.finalize_hex(),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn checksum_file_parsing_supports_common_formats() {
        let hash = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let other = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
        let multi = format!(
            "# comment\n{other}  other.zip\n{hash} *aCRF-Annotation-Tool-win-x64.zip\n"
        );
        assert_eq!(
            parse_sha256_for_asset(&multi, "aCRF-Annotation-Tool-win-x64.zip").as_deref(),
            Some(hash)
        );
        assert_eq!(
            parse_sha256_for_asset(hash, "any.zip").as_deref(),
            Some(hash)
        );
        assert_eq!(parse_sha256_for_asset("not a hash", "any.zip"), None);
    }

    #[test]
    fn release_json_parses_windows_asset_digest_and_checksum() {
        let digest = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let json = format!(
            r#"{{
                "tag_name": "v0.2.0",
                "name": "Release 0.2.0",
                "body": null,
                "html_url": "https://github.com/fzxbl237/acrf-annotation-tool-gpui/releases/tag/v0.2.0",
                "published_at": "2026-12-24T10:00:00Z",
                "draft": false,
                "assets": [
                    {{
                        "name": "acrf-linux-x64.tar.gz",
                        "browser_download_url": "https://github.com/fzxbl237/acrf-annotation-tool-gpui/releases/download/v0.2.0/linux.tar.gz",
                        "size": 100
                    }},
                    {{
                        "name": "aCRF-Annotation-Tool-win-x64.zip",
                        "browser_download_url": "https://objects.githubusercontent.com/win.zip",
                        "size": 2048,
                        "digest": "sha256:{digest}"
                    }},
                    {{
                        "name": "SHA256SUMS.txt",
                        "browser_download_url": "https://github.com/fzxbl237/acrf-annotation-tool-gpui/releases/download/v0.2.0/SHA256SUMS.txt",
                        "size": 96
                    }}
                ]
            }}"#
        );
        let info = parse_release_json(&json).unwrap();
        assert_eq!(info.version, "0.2.0");
        assert_eq!(info.body, "");
        assert_eq!(info.asset.name, "aCRF-Annotation-Tool-win-x64.zip");
        assert_eq!(info.asset.sha256.as_deref(), Some(digest));
        assert_eq!(
            info.checksum_asset_url.as_deref(),
            Some("https://github.com/fzxbl237/acrf-annotation-tool-gpui/releases/download/v0.2.0/SHA256SUMS.txt")
        );

        let draft = r#"{"tag_name":"v1.0.0","draft":true,"assets":[]}"#;
        assert!(parse_release_json(draft).is_err());
    }

    #[test]
    fn extract_zip_strips_single_top_dir_and_blocks_zip_slip() {
        let tmp = std::env::temp_dir().join(format!("acrf-zip-test-{}", Uuid::new_v4().simple()));
        fs::create_dir_all(&tmp).unwrap();

        let good_zip = tmp.join("good.zip");
        {
            let file = File::create(&good_zip).unwrap();
            let mut zw = zip::ZipWriter::new(file);
            let opts = SimpleFileOptions::default();
            zw.start_file("aCRF-Annotation-Tool/acrf-annotation-tool-gpui.exe", opts)
                .unwrap();
            zw.write_all(b"exe").unwrap();
            zw.start_file("aCRF-Annotation-Tool/resources/test.txt", opts)
                .unwrap();
            zw.write_all(b"res").unwrap();
            zw.finish().unwrap();
        }
        let payload = tmp.join("payload");
        let exe_name = extract_zip_to_payload(&good_zip, &payload, DEFAULT_EXE_NAME).unwrap();
        assert_eq!(exe_name, DEFAULT_EXE_NAME);
        assert!(payload.join(DEFAULT_EXE_NAME).is_file());
        assert!(payload.join("resources/test.txt").is_file());

        let evil_zip = tmp.join("evil.zip");
        {
            let file = File::create(&evil_zip).unwrap();
            let mut zw = zip::ZipWriter::new(file);
            let opts = SimpleFileOptions::default();
            zw.start_file("../escape.exe", opts).unwrap();
            zw.write_all(b"bad").unwrap();
            zw.finish().unwrap();
        }
        let evil_payload = tmp.join("evil_payload");
        assert!(extract_zip_to_payload(&evil_zip, &evil_payload, DEFAULT_EXE_NAME).is_err());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn apply_script_contains_required_safety_markers() {
        let script = build_apply_script();
        assert!(script.contains("$TargetPid"));
        assert!(script.contains("$SourceDir"));
        assert!(script.contains("$TargetDir"));
        assert!(script.contains("$ExeName"));
        assert!(script.contains("$StageDir"));
        assert!(script.contains("[System.IO.Directory]::CreateDirectory"));
        assert!(script.contains("[System.IO.File]::Copy"));
        assert!(script.contains("if (-not $exited)"));
        assert!(script.contains("Start-Process -FilePath $targetExe"));
        assert!(script.contains("update-error.log"));
    }

    #[test]
    fn security_validators_block_traversal_http_and_untrusted_hosts() {
        assert!(is_safe_asset_filename("aCRF-Annotation-Tool-win-x64.zip"));
        assert!(!is_safe_asset_filename("../evil.zip"));
        assert!(!is_safe_asset_filename("sub/evil.zip"));
        assert!(!is_safe_asset_filename(r"C:\evil.exe"));
        assert!(!is_safe_asset_filename(".."));

        assert!(validate_github_https_url("https://github.com/fzxbl237/repo/releases/download/v1.0.0/a.zip").is_ok());
        assert!(validate_github_https_url("https://objects.githubusercontent.com/path").is_ok());
        assert!(validate_github_https_url("http://github.com/a.zip").is_err());
        assert!(validate_github_https_url("https://evil.example.com/a.zip").is_err());
        assert!(parse_url("https://github.com/a\0b").is_err());
        assert!(parse_url("https://github.com:0/a").is_err());
    }
}
