//! Auto-updater for Clip it!:
//! - Resolves configured release feeds (never the legacy upstream `Bryson-he/laugh-clipper` repo)
//! - Filters for Clip it! release packages (`ClipIt-Setup-*.exe` / `ClipIt-*.exe`)
//! - Enforces mandatory SHA-256 verification, x64 PE validation, Clip it! PE VersionInfo identity,
//!   and Windows Authenticode policy (preventing arbitrary unsigned executable swapping or foreign updates)
//! - Stages verified packages in the private `%APPDATA%\Clip it!\updates` directory
//! - Re-verifies staged packages before manual restart or automatic startup installation
//! - Applies Inno Setup installers or performs atomic standalone `.exe` replacement with automatic
//!   backup, startup health check, and rollback if replacement or startup fails.

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Result};
use crossbeam_channel::Sender;
use once_cell::sync::OnceCell;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use windows::core::PCWSTR;
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};

use super::version::{self, UpdateFeedConfig};
use super::winutil;

pub mod startup;

const RETRY_WAITS_SECS: &[u64] = &[5, 30];
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;
const LAST_APPLY_RESULT_FILE: &str = "last-update-result.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseInfo {
    pub version: String,
    pub asset_name: String,
    pub url: String,
    pub size: u64,
    pub page: String,
    pub sha256: String,
    pub is_installer: bool,
    pub manual: bool,
}

#[derive(Debug, Clone)]
pub enum UpdateState {
    Idle,
    Unsupported { manual: bool },
    Checking { manual: bool },
    UpToDate { manual: bool },
    Available(ReleaseInfo),
    Downloading { version: String, progress: u32 },
    ReadyToInstall {
        startup_ready: bool,
        path: String,
        version: String,
        page: String,
        is_installer: bool,
    },
    Installing { version: String },
    Error { manual: bool, message: String },
}

impl UpdateState {
    pub fn ready_version(&self) -> Option<&str> {
        match self {
            UpdateState::ReadyToInstall { version, .. } => Some(version.as_str()),
            _ => None,
        }
    }

    pub fn is_busy(&self) -> bool {
        matches!(
            self,
            UpdateState::Checking { .. }
                | UpdateState::Downloading { .. }
                | UpdateState::Installing { .. }
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateApplyResult {
    pub status: String,
    pub target_version: String,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct VerifiedStagedUpdate {
    pub path: PathBuf,
    pub info: ReleaseInfo,
    pub required_signer_thumbprint: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct PeVersionStrings {
    pub product_name: String,
    pub file_description: String,
    pub internal_name: String,
    pub original_filename: String,
    pub company_name: String,
    pub file_version: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AuthenticodeInfo {
    status: String,
    thumbprint: Option<String>,
}

static CURRENT_EXE_SIGNATURE: OnceCell<Option<AuthenticodeInfo>> = OnceCell::new();

pub fn parse_version(v: &str) -> (u32, u32, u32) {
    let mut nums = [0u32; 3];
    let mut idx = 0usize;
    let mut cur = String::new();
    for ch in v.chars() {
        if ch.is_ascii_digit() {
            cur.push(ch);
        } else if !cur.is_empty() {
            if idx < 3 {
                nums[idx] = cur.parse().unwrap_or(0);
                idx += 1;
            }
            cur.clear();
        }
    }
    if !cur.is_empty() && idx < 3 {
        nums[idx] = cur.parse().unwrap_or(0);
    }
    (nums[0], nums[1], nums[2])
}

fn clean_version_tag(raw: &str) -> String {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    let without_channel = if lower.starts_with("clip-it-") {
        &trimmed["clip-it-".len()..]
    } else {
        trimmed
    };
    without_channel.trim_start_matches(['v', 'V']).to_string()
}

pub fn is_valid_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn compute_sha256(path: &Path) -> Result<String> {
    let mut f = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

pub fn verify_pe_x64_header(path: &Path) -> Result<()> {
    let mut f = File::open(path)?;
    let file_len = f.metadata()?.len();
    if file_len < 0x40 + 24 {
        return Err(anyhow!("update file is too small to be a Windows executable"));
    }
    let mut dos = [0u8; 0x40];
    f.read_exact(&mut dos)?;
    if &dos[0..2] != b"MZ" {
        return Err(anyhow!("update file is not a valid Windows PE executable"));
    }
    let e_lfanew = u32::from_le_bytes([dos[0x3C], dos[0x3D], dos[0x3E], dos[0x3F]]) as u64;
    if e_lfanew + 6 > file_len {
        return Err(anyhow!("update executable has a corrupt PE header"));
    }
    f.seek(SeekFrom::Start(e_lfanew))?;
    let mut pe_hdr = [0u8; 6];
    f.read_exact(&mut pe_hdr)?;
    if &pe_hdr[0..4] != b"PE\0\0" {
        return Err(anyhow!("update executable is missing the PE signature"));
    }
    let machine = u16::from_le_bytes([pe_hdr[4], pe_hdr[5]]);
    if machine != IMAGE_FILE_MACHINE_AMD64 {
        return Err(anyhow!(
            "update executable architecture (0x{:04x}) is not 64-bit Windows (x64)",
            machine
        ));
    }
    Ok(())
}

pub fn read_pe_version_strings(path: &Path) -> Result<PeVersionStrings> {
    let wpath = winutil::to_wide(&path.to_string_lossy());
    unsafe {
        let mut dummy = 0u32;
        let size = GetFileVersionInfoSizeW(PCWSTR(wpath.as_ptr()), Some(&mut dummy));
        if size == 0 {
            return Err(anyhow!(
                "update executable has no Windows version metadata (cannot verify Clip it! identity)"
            ));
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(
            PCWSTR(wpath.as_ptr()),
            Some(0),
            size,
            data.as_mut_ptr() as *mut _,
        )
        .map_err(|e| anyhow!("failed to read executable version metadata: {}", e))?;

        let mut langs = Vec::new();
        let trans_key = winutil::to_wide(r"\VarFileInfo\Translation");
        let mut ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        let mut len = 0u32;
        if VerQueryValueW(
            data.as_ptr() as *const _,
            PCWSTR(trans_key.as_ptr()),
            &mut ptr,
            &mut len,
        )
        .as_bool()
            && !ptr.is_null()
            && len >= 4
        {
            let count = (len as usize) / 4;
            let pairs = std::slice::from_raw_parts(ptr as *const u16, count * 2);
            for chunk in pairs.chunks_exact(2) {
                langs.push(format!("{:04x}{:04x}", chunk[0], chunk[1]));
            }
        }
        for fallback in ["040904b0", "040904e4", "000004b0"] {
            if !langs.iter().any(|l| l.eq_ignore_ascii_case(fallback)) {
                langs.push(fallback.to_string());
            }
        }

        let query_field = |field: &str| -> String {
            for lang in &langs {
                let key = winutil::to_wide(&format!(r"\StringFileInfo\{}\{}", lang, field));
                let mut vptr: *mut std::ffi::c_void = std::ptr::null_mut();
                let mut vlen = 0u32;
                if VerQueryValueW(
                    data.as_ptr() as *const _,
                    PCWSTR(key.as_ptr()),
                    &mut vptr,
                    &mut vlen,
                )
                .as_bool()
                    && !vptr.is_null()
                    && vlen > 1
                {
                    let slice = std::slice::from_raw_parts(vptr as *const u16, vlen as usize);
                    let text = winutil::from_wide_slice(slice).trim().to_string();
                    if !text.is_empty() {
                        return text;
                    }
                }
            }
            String::new()
        };

        Ok(PeVersionStrings {
            product_name: query_field("ProductName"),
            file_description: query_field("FileDescription"),
            internal_name: query_field("InternalName"),
            original_filename: query_field("OriginalFilename"),
            company_name: query_field("CompanyName"),
            file_version: query_field("FileVersion"),
        })
    }
}

pub fn verify_pe_app_identity(path: &Path, is_installer: bool) -> Result<()> {
    verify_pe_x64_header(path)?;
    let meta = read_pe_version_strings(path)?;

    if is_installer {
        let fields = [
            meta.product_name.as_str(),
            meta.file_description.as_str(),
            meta.company_name.as_str(),
        ];
        let matches_app = fields.iter().any(|f| {
            let lower = f.to_ascii_lowercase();
            lower.contains("clip it!") || lower.contains("clip-it")
        });
        if !matches_app {
            return Err(anyhow!(
                "installer metadata does not identify Clip it! (ProductName='{}', FileDescription='{}')",
                meta.product_name,
                meta.file_description
            ));
        }
    } else {
        if meta.product_name != version::APP_NAME {
            return Err(anyhow!(
                "executable ProductName '{}' does not match '{}' (refusing cross-channel or foreign binary)",
                meta.product_name,
                version::APP_NAME
            ));
        }
        if meta.internal_name != version::PRODUCT_INTERNAL_NAME {
            return Err(anyhow!(
                "executable InternalName '{}' does not match '{}'",
                meta.internal_name,
                version::PRODUCT_INTERNAL_NAME
            ));
        }
        if !meta
            .original_filename
            .eq_ignore_ascii_case(version::PRODUCT_ORIGINAL_FILENAME)
        {
            return Err(anyhow!(
                "executable OriginalFilename '{}' does not match '{}'",
                meta.original_filename,
                version::PRODUCT_ORIGINAL_FILENAME
            ));
        }
    }

    Ok(())
}

fn query_authenticode(path: &Path) -> Result<AuthenticodeInfo> {
    let esc = path.to_string_lossy().replace('\'', "''");
    let cmd = format!(
        "$s = Get-AuthenticodeSignature -LiteralPath '{}'; \
         $tp = if ($s.SignerCertificate) {{ $s.SignerCertificate.Thumbprint }} else {{ '' }}; \
         Write-Output \"$($s.Status)|$tp\"",
        esc
    );
    let out = Command::new("powershell.exe")
        .env_remove("PSModulePath")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            &cmd,
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()?;
    if !out.status.success() {
        return Err(anyhow!(
            "Authenticode signature inspection failed (exit {:?})",
            out.status.code()
        ));
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let line = stdout.lines().last().unwrap_or("").trim();
    let (status, tp) = line.split_once('|').unwrap_or((line, ""));
    let thumbprint = version::normalize_thumbprint(tp);
    Ok(AuthenticodeInfo {
        status: status.trim().to_string(),
        thumbprint,
    })
}

fn current_exe_authenticode() -> Option<&'static AuthenticodeInfo> {
    CURRENT_EXE_SIGNATURE
        .get_or_init(|| {
            let exe = std::env::current_exe().ok()?;
            query_authenticode(&exe).ok()
        })
        .as_ref()
}

fn verify_authenticode_policy(
    candidate: &Path,
    required_thumbprint: Option<&str>,
    current_sig: Option<&AuthenticodeInfo>,
) -> Result<()> {
    let cand = query_authenticode(candidate)?;

    // Reject explicitly tampered, revoked, or untrusted signatures in all modes.
    if !cand.status.eq_ignore_ascii_case("Valid") && !cand.status.eq_ignore_ascii_case("NotSigned")
    {
        return Err(anyhow!(
            "update signature check failed (Authenticode status: '{}')",
            cand.status
        ));
    }

    let expected_tp = required_thumbprint
        .and_then(version::normalize_thumbprint)
        .or_else(|| {
            current_sig.and_then(|s| {
                if s.status.eq_ignore_ascii_case("Valid") {
                    s.thumbprint.clone()
                } else {
                    None
                }
            })
        });

    if let Some(expected) = expected_tp {
        if !cand.status.eq_ignore_ascii_case("Valid") {
            return Err(anyhow!(
                "update must be Authenticode-signed by certificate {} (got '{}')",
                expected,
                cand.status
            ));
        }
        match cand.thumbprint.as_deref() {
            Some(actual) if actual.eq_ignore_ascii_case(&expected) => {}
            Some(actual) => {
                return Err(anyhow!(
                    "update signer certificate {} does not match trusted certificate {}",
                    actual,
                    expected
                ));
            }
            None => {
                return Err(anyhow!("update is missing signer certificate metadata"));
            }
        }
    }

    Ok(())
}

/// Full verification of a downloaded update package:
/// 1. Exact non-zero file size
/// 2. Mandatory 64-hex SHA-256 digest match
/// 3. Valid x64 Windows PE header + Clip it! PE VersionInfo identity
/// 4. Windows Authenticode policy (enforces matching cert if running binary or feed requires signing,
///    and rejects tampered/invalid signatures)
pub fn verify_download(path: &Path, info: &ReleaseInfo) -> Result<()> {
    verify_download_with_policy(
        path,
        info,
        version::update_feed_config().required_signer_thumbprint(),
        current_exe_authenticode(),
    )
}

fn verify_download_with_policy(
    path: &Path,
    info: &ReleaseInfo,
    required_signer_thumbprint: Option<&str>,
    current_sig: Option<&AuthenticodeInfo>,
) -> Result<()> {
    let size = fs::metadata(path)?.len();
    if size == 0 {
        return Err(anyhow!("the downloaded update file is empty"));
    }
    if info.size > 0 && size != info.size {
        return Err(anyhow!(
            "the download is incomplete ({} of {} bytes)",
            size,
            info.size
        ));
    }

    let expected_sha = info.sha256.trim().to_ascii_lowercase();
    if !is_valid_sha256(&expected_sha) {
        return Err(anyhow!(
            "refusing unverified update: release is missing a valid SHA-256 digest"
        ));
    }
    let actual_sha = compute_sha256(path)?;
    if actual_sha != expected_sha {
        return Err(anyhow!(
            "the download doesn't match the published SHA-256 checksum"
        ));
    }

    verify_pe_app_identity(path, info.is_installer)?;
    verify_authenticode_policy(path, required_signer_thumbprint, current_sig)?;
    Ok(())
}

fn sanitize_filename(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn staging_dir() -> PathBuf {
    version::updates_dir()
}

fn download_dest(info: &ReleaseInfo) -> PathBuf {
    let file_name = if info.asset_name.is_empty() {
        format!("ClipIt-{}.exe", info.version)
    } else {
        sanitize_filename(&info.asset_name)
    };
    staging_dir().join(format!(
        "ClipIt-Update-{}-{}",
        sanitize_filename(&info.version),
        file_name
    ))
}

fn is_installer_asset(name: &str, kind: Option<&str>) -> bool {
    if let Some(k) = kind {
        if k.eq_ignore_ascii_case("installer") {
            return true;
        }
        if k.eq_ignore_ascii_case("standalone") {
            return false;
        }
    }
    let lower = name.to_ascii_lowercase();
    lower.contains("setup") || lower.contains("installer")
}

/// Strictly match only Clip it! `.exe` packages.
pub fn is_app_asset_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    lower.ends_with(".exe") && (lower.starts_with("clipit") || lower.starts_with("clip-it"))
}

/// Detect whether this process is running from an Inno Setup installation (has `unins000.exe` next to exe).
pub fn is_inno_setup_install() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("unins000.exe").is_file()))
        .unwrap_or(false)
}

fn validate_asset_url(url: &str, feed: &UpdateFeedConfig) -> Result<()> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err(anyhow!("release asset has an empty download URL"));
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("bryson-he/laugh-clipper") {
        return Err(anyhow!(
            "blocked cross-channel download URL pointing to original Clip it! repository"
        ));
    }

    match feed {
        UpdateFeedConfig::LocalManifest { .. } => {
            if lower.starts_with("https://")
                || version::is_loopback_http_url(trimmed)
                || lower.starts_with("file://")
                || Path::new(trimmed).is_absolute()
            {
                Ok(())
            } else {
                Err(anyhow!(
                    "unsupported download URL '{}' in local manifest",
                    trimmed
                ))
            }
        }
        UpdateFeedConfig::ManifestUrl {
            url: manifest_url, ..
        } => {
            if lower.starts_with("https://") {
                Ok(())
            } else if version::is_loopback_http_url(manifest_url)
                && version::is_loopback_http_url(trimmed)
            {
                Ok(())
            } else {
                Err(anyhow!(
                    "refusing non-HTTPS update download URL '{}'",
                    trimmed
                ))
            }
        }
        UpdateFeedConfig::GitHubReleases { .. } => {
            let allowed_host = lower.starts_with("https://github.com/")
                || lower.starts_with("https://objects.githubusercontent.com/")
                || lower.starts_with("https://release-assets.githubusercontent.com/")
                || lower.starts_with("https://api.github.com/");
            if allowed_host {
                Ok(())
            } else {
                Err(anyhow!(
                    "refusing GitHub release asset URL on untrusted host '{}'",
                    trimmed
                ))
            }
        }
        UpdateFeedConfig::BlockedOriginalRepo { repo } => Err(anyhow!(
            "blocked legacy upstream repository '{}'",
            repo
        )),
        UpdateFeedConfig::Unconfigured => Err(anyhow!("update feed is not configured")),
    }
}

fn extract_inline_sha256(asset: &Value) -> Option<String> {
    if let Some(sha) = asset.get("sha256").and_then(Value::as_str) {
        let s = sha.trim().to_ascii_lowercase();
        if is_valid_sha256(&s) {
            return Some(s);
        }
    }
    if let Some(digest) = asset.get("digest").and_then(Value::as_str) {
        let s = digest
            .trim()
            .strip_prefix("sha256:")
            .or_else(|| digest.trim().strip_prefix("SHA256:"))
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if is_valid_sha256(&s) {
            return Some(s);
        }
    }
    None
}

pub fn parse_sha256sums_for_asset(text: &str, asset_name: &str) -> Option<String> {
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else {
            continue;
        };
        if !is_valid_sha256(hash) {
            continue;
        }
        let rest = parts.collect::<Vec<_>>().join(" ");
        let fname = rest.trim_start_matches('*').trim();
        let base = Path::new(fname)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| fname.to_string());
        if base.eq_ignore_ascii_case(asset_name) {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

fn pick_app_asset(data: &Value, prefer_installer: bool) -> Result<(&Value, String, bool)> {
    let assets = data
        .get("assets")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("release metadata is missing an assets list"))?;

    let mut matched_assets: Vec<(&Value, String, bool)> = Vec::new();
    let mut saw_foreign_exe = false;

    for a in assets {
        let Some(name) = a.get("name").and_then(Value::as_str) else {
            continue;
        };
        if is_app_asset_name(name) {
            let kind = a.get("kind").and_then(Value::as_str);
            matched_assets.push((a, name.to_string(), is_installer_asset(name, kind)));
        } else if name.to_ascii_lowercase().ends_with(".exe") {
            saw_foreign_exe = true;
        }
    }

    if matched_assets.is_empty() {
        if saw_foreign_exe {
            return Err(anyhow!(
                "release only contains foreign executables (cross-channel update rejected)"
            ));
        }
        return Err(anyhow!(
            "release does not contain a Clip it! executable asset"
        ));
    }

    matched_assets.sort_by_key(|(_, _, is_inst)| {
        if prefer_installer {
            !*is_inst
        } else {
            *is_inst
        }
    });
    Ok(matched_assets.into_iter().next().unwrap())
}

fn fetch_companion_text(url: &str, feed: &UpdateFeedConfig) -> Result<String> {
    validate_asset_url(url, feed)?;
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()?;
    let text = client
        .get(url)
        .header("User-Agent", "ClipIt")
        .send()?
        .error_for_status()?
        .text()?;
    Ok(text)
}

fn find_companion_sha256(
    data: &Value,
    asset_name: &str,
    feed: &UpdateFeedConfig,
) -> Result<Option<String>> {
    let Some(assets) = data.get("assets").and_then(Value::as_array) else {
        return Ok(None);
    };

    // 1. Prefer companion `clip-it-manifest.json` (also verifies channel binding!)
    for a in assets {
        let name = a.get("name").and_then(Value::as_str).unwrap_or("");
        if name.eq_ignore_ascii_case("clip-it-manifest.json") {
            if let Some(url) = a.get("browser_download_url").and_then(Value::as_str) {
                let raw = fetch_companion_text(url, feed)?;
                let m: Value = serde_json::from_str(&raw)?;
                let ch = m.get("channel").and_then(Value::as_str).unwrap_or("");
                if ch != version::UPDATE_CHANNEL {
                    return Err(anyhow!(
                        "companion manifest channel '{}' does not match '{}'",
                        ch,
                        version::UPDATE_CHANNEL
                    ));
                }
                if let Some(m_assets) = m.get("assets").and_then(Value::as_array) {
                    for ma in m_assets {
                        let mname = ma.get("name").and_then(Value::as_str).unwrap_or("");
                        if mname.eq_ignore_ascii_case(asset_name) {
                            if let Some(sha) = extract_inline_sha256(ma) {
                                return Ok(Some(sha));
                            }
                        }
                    }
                }
            }
        }
    }

    // 2. Fall back to `SHA256SUMS.txt` or `<asset_name>.sha256` in the same release
    let per_asset_sum = format!("{}.sha256", asset_name);
    for a in assets {
        let name = a.get("name").and_then(Value::as_str).unwrap_or("");
        if name.eq_ignore_ascii_case("SHA256SUMS.txt")
            || name.eq_ignore_ascii_case("SHA256SUMS")
            || name.eq_ignore_ascii_case(&per_asset_sum)
        {
            if let Some(url) = a.get("browser_download_url").and_then(Value::as_str) {
                let raw = fetch_companion_text(url, feed)?;
                if let Some(sha) = parse_sha256sums_for_asset(&raw, asset_name) {
                    return Ok(Some(sha));
                }
                // Bare single-hash `.sha256` file
                let first_tok = raw.split_whitespace().next().unwrap_or("");
                if name.eq_ignore_ascii_case(&per_asset_sum) && is_valid_sha256(first_tok) {
                    return Ok(Some(first_tok.to_ascii_lowercase()));
                }
            }
        }
    }

    Ok(None)
}

fn parse_release_info_for_feed(
    data: &Value,
    manual: bool,
    feed: &UpdateFeedConfig,
    current_version: &str,
    prefer_installer: bool,
    allow_companion_fetch: bool,
) -> Result<Option<ReleaseInfo>> {
    // Channel & AppID validation
    let channel_opt = data.get("channel").and_then(Value::as_str).map(str::trim);
    match feed {
        UpdateFeedConfig::ManifestUrl { .. } | UpdateFeedConfig::LocalManifest { .. } => {
            if channel_opt != Some(version::UPDATE_CHANNEL) {
                return Err(anyhow!(
                    "manifest channel '{}' does not match '{}'",
                    channel_opt.unwrap_or("<missing>"),
                    version::UPDATE_CHANNEL
                ));
            }
        }
        UpdateFeedConfig::GitHubReleases { .. } => {
            if let Some(ch) = channel_opt {
                if ch != version::UPDATE_CHANNEL {
                    return Err(anyhow!(
                        "release channel '{}' does not match '{}'",
                        ch,
                        version::UPDATE_CHANNEL
                    ));
                }
            }
        }
        UpdateFeedConfig::BlockedOriginalRepo { repo } => {
            return Err(anyhow!(
                "blocked legacy upstream repository '{}'",
                repo
            ));
        }
        UpdateFeedConfig::Unconfigured => {
            return Err(anyhow!("update feed is not configured"));
        }
    }

    if let Some(app_id) = data.get("app_id").and_then(Value::as_str).map(str::trim) {
        if !app_id.is_empty() && app_id != version::APP_ID {
            return Err(anyhow!(
                "release app_id '{}' does not match '{}'",
                app_id,
                version::APP_ID
            ));
        }
    }

    let raw_ver = data
        .get("version")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| data.get("tag_name").and_then(Value::as_str))
        .unwrap_or("");
    let cleaned_ver = clean_version_tag(raw_ver);
    if cleaned_ver.is_empty() || parse_version(&cleaned_ver) == (0, 0, 0) {
        return Err(anyhow!("release metadata is missing a valid version"));
    }

    if parse_version(&cleaned_ver) <= parse_version(current_version) {
        return Ok(None);
    }

    let (asset, asset_name, is_installer) = pick_app_asset(data, prefer_installer)?;
    let url = asset
        .get("browser_download_url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    validate_asset_url(&url, feed)?;

    let mut sha256 = extract_inline_sha256(asset);
    if sha256.is_none() && allow_companion_fetch {
        sha256 = find_companion_sha256(data, &asset_name, feed)?;
    }
    let Some(sha256) = sha256 else {
        return Err(anyhow!(
            "release asset '{}' is missing a required SHA-256 checksum",
            asset_name
        ));
    };

    let size = asset.get("size").and_then(Value::as_u64).unwrap_or(0);
    let page = data
        .get("html_url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    Ok(Some(ReleaseInfo {
        version: cleaned_ver,
        asset_name,
        url,
        size,
        page,
        sha256,
        is_installer,
        manual,
    }))
}

fn resolve_local_asset_path(url: &str, manifest_path: &Path) -> Option<PathBuf> {
    if let Some(stripped) = url.strip_prefix("file:///") {
        return Some(PathBuf::from(stripped.replace('/', "\\")));
    }
    if let Some(stripped) = url.strip_prefix("file://") {
        return Some(PathBuf::from(stripped.replace('/', "\\")));
    }
    let p = Path::new(url);
    if p.is_absolute() && p.is_file() {
        return Some(p.to_path_buf());
    }
    if !url.starts_with("http://") && !url.starts_with("https://") {
        if let Some(parent) = manifest_path.parent() {
            let joined = parent.join(url);
            if joined.is_file() {
                return Some(joined);
            }
        }
    }
    None
}

fn download_release(
    info: &ReleaseInfo,
    feed: &UpdateFeedConfig,
    tx: &Sender<UpdateState>,
) -> Result<PathBuf> {
    validate_asset_url(&info.url, feed)?;
    let dir = staging_dir();
    fs::create_dir_all(&dir)?;
    let dest = download_dest(info);

    // Reuse an already-staged and still-verified package instead of re-downloading.
    if dest.is_file()
        && verify_download_with_policy(
            &dest,
            info,
            feed.required_signer_thumbprint(),
            current_exe_authenticode(),
        )
        .is_ok()
    {
        return Ok(dest);
    }

    let part = dest.with_extension("part");
    let res: Result<()> = (|| {
        let _ = tx.send(UpdateState::Downloading {
            version: info.version.clone(),
            progress: 0,
        });

        let local_src = match feed {
            UpdateFeedConfig::LocalManifest { path, .. } => {
                resolve_local_asset_path(&info.url, path)
            }
            _ => None,
        };

        if let Some(src_path) = local_src {
            fs::copy(&src_path, &part)?;
            let _ = tx.send(UpdateState::Downloading {
                version: info.version.clone(),
                progress: 100,
            });
        } else {
            let client = reqwest::blocking::Client::builder()
                .connect_timeout(Duration::from_secs(20))
                .timeout(Duration::from_secs(600))
                .build()?;
            let mut resp = client
                .get(&info.url)
                .header("User-Agent", "ClipIt")
                .send()?
                .error_for_status()?;
            let total = resp.content_length().unwrap_or(info.size);
            let mut out = File::create(&part)?;
            let mut buf = vec![0u8; 256 * 1024];
            let mut done = 0u64;
            let mut last_pct = 0u32;
            loop {
                let n = resp.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                out.write_all(&buf[..n])?;
                done += n as u64;
                let pct = if total > 0 {
                    ((done * 100) / total).min(100) as u32
                } else {
                    0
                };
                if pct != last_pct {
                    last_pct = pct;
                    let _ = tx.send(UpdateState::Downloading {
                        version: info.version.clone(),
                        progress: pct,
                    });
                }
            }
            out.flush()?;
        }

        verify_download_with_policy(
            &part,
            info,
            feed.required_signer_thumbprint(),
            current_exe_authenticode(),
        )?;
        winutil::replace_file_atomic(&part, &dest)?;
        Ok(())
    })();

    if let Err(e) = res {
        let _ = fs::remove_file(&part);
        return Err(e);
    }
    Ok(dest)
}

fn check_directory_writable(dir: &Path) -> Result<()> {
    let probe = dir.join(format!(
        ".clip-it-write-probe-{}.tmp",
        std::process::id()
    ));
    let mut f = File::create(&probe).map_err(|e| {
        anyhow!(
            "cannot write to installation directory '{}': {}",
            dir.display(),
            e
        )
    })?;
    f.write_all(b"ok")?;
    drop(f);
    let _ = fs::remove_file(&probe);
    Ok(())
}

fn ps_single_quote(s: &str) -> String {
    s.replace('\'', "''")
}

/// Spawn the hidden PowerShell helper that waits for `wait_pid` to exit, re-verifies SHA-256,
/// atomically swaps `target_exe` with `staged_src` (keeping a `.bak` backup), relaunches
/// `target_exe`, and rolls back automatically if replacement or startup fails.
pub fn spawn_standalone_swap_script_for_target(
    wait_pid: u32,
    staged_src: &Path,
    target_exe: &Path,
    expected_sha256: &str,
    target_version: &str,
    status_file: &Path,
    script_dir: &Path,
    relaunch_args: &[&str],
) -> Result<PathBuf> {
    if !staged_src.is_file() {
        return Err(anyhow!("staged update file is missing"));
    }
    if !is_valid_sha256(expected_sha256) {
        return Err(anyhow!("missing valid SHA-256 digest for standalone swap"));
    }
    let target_dir = target_exe
        .parent()
        .ok_or_else(|| anyhow!("target executable has no parent directory"))?;
    check_directory_writable(target_dir)?;

    fs::create_dir_all(script_dir)?;
    let script_path = script_dir.join(format!("apply-clip-it-update-{}.ps1", wait_pid));
    let args_literal = relaunch_args
        .iter()
        .map(|a| format!("'{}'", ps_single_quote(a)))
        .collect::<Vec<_>>()
        .join(", ");

    let script = format!(
        "$ErrorActionPreference = 'Stop'\r\n\
         $pidToWait = {pid}\r\n\
         $src = '{src}'\r\n\
         $dst = '{dst}'\r\n\
         $expectedSha = '{sha}'\r\n\
         $targetVersion = '{ver}'\r\n\
         $statusFile = '{status}'\r\n\
         $relaunchArgs = @({args})\r\n\
         function Write-UpdateStatus([string]$status, [string]$message) {{\r\n\
             try {{\r\n\
                 $dir = Split-Path -Parent $statusFile\r\n\
                 if ($dir -and -not (Test-Path -LiteralPath $dir)) {{\r\n\
                     New-Item -ItemType Directory -Force -Path $dir | Out-Null\r\n\
                 }}\r\n\
                 $payload = @{{ status = $status; target_version = $targetVersion; message = $message }} | ConvertTo-Json -Compress\r\n\
                 $utf8 = New-Object System.Text.UTF8Encoding($false)\r\n\
                 [System.IO.File]::WriteAllText($statusFile, $payload, $utf8)\r\n\
             }} catch {{}}\r\n\
         }}\r\n\
         function Start-TargetApp([string]$exePath) {{\r\n\
             $workDir = Split-Path -Parent $exePath\r\n\
             if ($relaunchArgs.Count -gt 0) {{\r\n\
                 return Start-Process -FilePath $exePath -ArgumentList $relaunchArgs -WorkingDirectory $workDir -PassThru\r\n\
             }} else {{\r\n\
                 return Start-Process -FilePath $exePath -WorkingDirectory $workDir -PassThru\r\n\
             }}\r\n\
         }}\r\n\
         function Get-FileSha256Hex([string]$filePath) {{\r\n\
             $sha = [System.Security.Cryptography.SHA256]::Create()\r\n\
             try {{\r\n\
                 $fs = [System.IO.File]::Open($filePath, [System.IO.FileMode]::Open, [System.IO.FileAccess]::Read, [System.IO.FileShare]::ReadWrite)\r\n\
                 try {{\r\n\
                     $hashBytes = $sha.ComputeHash($fs)\r\n\
                     return ([System.BitConverter]::ToString($hashBytes) -replace '-', '').ToLowerInvariant()\r\n\
                 }} finally {{\r\n\
                     $fs.Dispose()\r\n\
                 }}\r\n\
             }} finally {{\r\n\
                 $sha.Dispose()\r\n\
             }}\r\n\
         }}\r\n\
         $exited = $false\r\n\
         for ($i = 0; $i -lt 200; $i++) {{\r\n\
             if (-not (Get-Process -Id $pidToWait -ErrorAction SilentlyContinue)) {{\r\n\
                 $exited = $true\r\n\
                 break\r\n\
             }}\r\n\
             Start-Sleep -Milliseconds 150\r\n\
         }}\r\n\
         if (-not $exited) {{\r\n\
             Write-UpdateStatus 'timeout' 'Timed out waiting for Clip it! to exit before updating.'\r\n\
             Remove-Item -LiteralPath $PSCommandPath -Force -ErrorAction SilentlyContinue\r\n\
             exit 1\r\n\
         }}\r\n\
         try {{\r\n\
             if (-not (Test-Path -LiteralPath $src)) {{ throw 'Staged update file is missing.' }}\r\n\
             $actualHash = Get-FileSha256Hex $src\r\n\
             if ($actualHash -ne $expectedSha) {{ throw \"Staged update SHA-256 mismatch.\" }}\r\n\
         }} catch {{\r\n\
             Write-UpdateStatus 'verification_failed' $_.Exception.Message\r\n\
             Remove-Item -LiteralPath $src -Force -ErrorAction SilentlyContinue\r\n\
             try {{ Start-TargetApp $dst | Out-Null }} catch {{}}\r\n\
             Remove-Item -LiteralPath $PSCommandPath -Force -ErrorAction SilentlyContinue\r\n\
             exit 1\r\n\
         }}\r\n\
         $stage = \"$dst.new.$pidToWait\"\r\n\
         $backup = \"$dst.bak.$pidToWait\"\r\n\
         try {{\r\n\
             Copy-Item -LiteralPath $src -Destination $stage -Force -ErrorAction Stop\r\n\
             $stageHash = Get-FileSha256Hex $stage\r\n\
             if ($stageHash -ne $expectedSha) {{ throw 'Staged copy checksum mismatch after copy.' }}\r\n\
         }} catch {{\r\n\
             Remove-Item -LiteralPath $stage -Force -ErrorAction SilentlyContinue\r\n\
             Write-UpdateStatus 'stage_failed' ('Could not stage update safely: ' + $_.Exception.Message)\r\n\
             try {{ Start-TargetApp $dst | Out-Null }} catch {{}}\r\n\
             Remove-Item -LiteralPath $PSCommandPath -Force -ErrorAction SilentlyContinue\r\n\
             exit 1\r\n\
         }}\r\n\
         $swapped = $false\r\n\
         $lastErr = ''\r\n\
         for ($i = 0; $i -lt 40; $i++) {{\r\n\
             try {{\r\n\
                 if (Test-Path -LiteralPath $backup) {{ throw 'A previous backup is already present.' }}\r\n\
                 [System.IO.File]::Replace($stage, $dst, $backup, $true)\r\n\
                 $swapped = $true\r\n\
                 break\r\n\
             }} catch {{\r\n\
                 $lastErr = $_.Exception.Message\r\n\
                 if (Test-Path -LiteralPath $backup) {{\r\n\
                     if (-not (Test-Path -LiteralPath $dst)) {{\r\n\
                         try {{ Move-Item -LiteralPath $backup -Destination $dst -ErrorAction Stop }} catch {{}}\r\n\
                     }}\r\n\
                     break\r\n\
                 }}\r\n\
                 Start-Sleep -Milliseconds 250\r\n\
             }}\r\n\
         }}\r\n\
         if (-not $swapped) {{\r\n\
             Remove-Item -LiteralPath $stage -Force -ErrorAction SilentlyContinue\r\n\
             Write-UpdateStatus 'swap_failed' ('Could not replace executable; previous version preserved. ' + $lastErr)\r\n\
             try {{ Start-TargetApp $dst | Out-Null }} catch {{}}\r\n\
             Remove-Item -LiteralPath $PSCommandPath -Force -ErrorAction SilentlyContinue\r\n\
             exit 1\r\n\
         }}\r\n\
         $launchFailed = $false\r\n\
         $launchErr = ''\r\n\
         try {{\r\n\
             $proc = Start-TargetApp $dst\r\n\
             Start-Sleep -Milliseconds 1000\r\n\
             $proc.Refresh()\r\n\
             if ($proc.HasExited) {{\r\n\
                 $launchFailed = $true\r\n\
                 $launchErr = \"Updated app exited immediately with code $($proc.ExitCode).\"\r\n\
             }}\r\n\
         }} catch {{\r\n\
             $launchFailed = $true\r\n\
             $launchErr = 'Updated app failed to start: ' + $_.Exception.Message\r\n\
         }}\r\n\
         if ($launchFailed) {{\r\n\
             $failedPath = \"$dst.failed.$pidToWait\"\r\n\
             try {{\r\n\
                 if (Test-Path -LiteralPath $dst) {{ Move-Item -LiteralPath $dst -Destination $failedPath -Force -ErrorAction SilentlyContinue }}\r\n\
                 if (Test-Path -LiteralPath $backup) {{ Move-Item -LiteralPath $backup -Destination $dst -Force -ErrorAction Stop }}\r\n\
                 Remove-Item -LiteralPath $failedPath -Force -ErrorAction SilentlyContinue\r\n\
                 Remove-Item -LiteralPath $src -Force -ErrorAction SilentlyContinue\r\n\
                 Write-UpdateStatus 'rolled_back' (\"Update v$targetVersion failed on startup and was rolled back to the previous version. \" + $launchErr)\r\n\
                 try {{ Start-TargetApp $dst | Out-Null }} catch {{}}\r\n\
             }} catch {{\r\n\
                 Write-UpdateStatus 'rollback_failed' (\"Update v$targetVersion failed ($launchErr) and rollback hit an error: \" + $_.Exception.Message)\r\n\
             }}\r\n\
             Remove-Item -LiteralPath $PSCommandPath -Force -ErrorAction SilentlyContinue\r\n\
             exit 1\r\n\
         }}\r\n\
         Remove-Item -LiteralPath $backup -Force -ErrorAction SilentlyContinue\r\n\
         Remove-Item -LiteralPath $src -Force -ErrorAction SilentlyContinue\r\n\
         Write-UpdateStatus 'applied' \"Updated Clip it! cleanly to v$targetVersion.\"\r\n\
         Remove-Item -LiteralPath $PSCommandPath -Force -ErrorAction SilentlyContinue\r\n\
         exit 0\r\n",
        pid = wait_pid,
        src = ps_single_quote(&staged_src.to_string_lossy()),
        dst = ps_single_quote(&target_exe.to_string_lossy()),
        sha = ps_single_quote(&expected_sha256.to_ascii_lowercase()),
        ver = ps_single_quote(target_version),
        status = ps_single_quote(&status_file.to_string_lossy()),
        args = args_literal,
    );

    fs::write(&script_path, script)?;
    Command::new("powershell.exe")
        .env_remove("PSModulePath")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(&script_path)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()?;
    Ok(script_path)
}

/// Re-verify a staged package and launch the update/restart sequence.
/// Caller should release the single-instance mutex before calling and quit immediately on `Ok(())`.
pub fn spawn_verified_update_and_restart(
    path: &str,
    info: &ReleaseInfo,
    required_signer_thumbprint: Option<&str>,
) -> Result<()> {
    let update_path = Path::new(path);
    if !update_path.is_file() {
        return Err(anyhow!("downloaded update file is missing"));
    }

    // Re-verify immediately before apply (guards against TOCTOU tampering while staged).
    verify_download_with_policy(
        update_path,
        info,
        required_signer_thumbprint,
        current_exe_authenticode(),
    )?;

    if info.is_installer {
        if is_inno_setup_install() {
            startup::start_installer(&staging_dir(), update_path, &std::env::current_exe()?, info, false, std::process::id())?;
            startup::forget_pending(&info.version);
        } else {
            // A portable-to-installed migration has no existing installation to restore.
            Command::new(update_path).args(["/SP-", "/SILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/CLOSEAPPLICATIONS"]).spawn()?;
        }
        Ok(())
    } else {
        let current_exe = std::env::current_exe()?;
        let pid = std::process::id();
        let status_file = staging_dir().join(LAST_APPLY_RESULT_FILE);
        let _ = spawn_standalone_swap_script_for_target(
            pid,
            update_path,
            &current_exe,
            &info.sha256,
            &info.version,
            &status_file,
            &staging_dir(),
            &[],
        )?;
        Ok(())
    }
}

/// Consume the last result. The swap helper owns backup files until it verifies startup.
pub fn consume_last_apply_result() -> Option<UpdateApplyResult> {
    let status_file = staging_dir().join(LAST_APPLY_RESULT_FILE);
    let raw = fs::read_to_string(&status_file).ok()?;
    let _ = fs::remove_file(&status_file);
    serde_json::from_str::<UpdateApplyResult>(&raw).ok()
}

pub struct Updater {
    busy: Arc<AtomicBool>,
    latest: Arc<Mutex<Option<(ReleaseInfo, UpdateFeedConfig)>>>,
    staged: Arc<Mutex<Option<VerifiedStagedUpdate>>>,
    tx: Sender<UpdateState>,
}

impl Updater {
    pub fn new(tx: Sender<UpdateState>) -> Self {
        Self {
            busy: Arc::new(AtomicBool::new(false)),
            latest: Arc::new(Mutex::new(None)),
            staged: Arc::new(Mutex::new(None)),
            tx,
        }
    }

    pub fn has_custom_manifest() -> bool {
        std::env::var_os("CLIP_IT_UPDATE_MANIFEST").is_some_and(|v| !v.is_empty())
    }

    pub fn allow_dev_updates() -> bool {
        Self::has_custom_manifest()
            || std::env::var_os("CLIP_IT_ALLOW_DEV_UPDATE")
                .is_some_and(|v| v != "0" && !v.is_empty())
    }

    pub fn unsupported_reason() -> String {
        if version::design_preview() || !version::ALLOW_RELEASE_UPDATES {
            return "Release updates are disabled for this build.".to_string();
        }
        match version::update_feed_config() {
            UpdateFeedConfig::BlockedOriginalRepo { repo } => format!(
                "Blocked legacy upstream repo '{}'. Configure a dedicated update feed instead.",
                repo
            ),
            UpdateFeedConfig::Unconfigured => {
                "No update feed is configured yet. Publish to a repository or add update-feed.json."
                    .to_string()
            }
            _ => {
                if !version::is_packaged() && !Self::allow_dev_updates() {
                    "Updates run in packaged Clip it! builds (or with CLIP_IT_ALLOW_DEV_UPDATE=1)."
                        .to_string()
                } else {
                    String::new()
                }
            }
        }
    }

    pub fn supported() -> bool {
        if version::design_preview() || !version::ALLOW_RELEASE_UPDATES {
            return false;
        }
        let feed = version::update_feed_config();
        if !feed.is_configured() {
            return false;
        }
        matches!(feed, UpdateFeedConfig::LocalManifest { .. })
            || Self::has_custom_manifest()
            || version::is_packaged()
            || Self::allow_dev_updates()
    }

    /// Retrieve the verified staged release metadata for a `ReadyToInstall` path.
    pub fn verified_staged_for(&self, path: &str) -> Option<VerifiedStagedUpdate> {
        let guard = self.staged.lock();
        let staged = guard.as_ref()?;
        if staged.path == Path::new(path) {
            Some(staged.clone())
        } else {
            None
        }
    }

    /// Check for updates on the configured feed. When a newer verified release is found,
    /// downloads and verifies it in the background and transitions to `UpdateState::ReadyToInstall`.
    pub fn check(&self, manual: bool) {
        if !Self::supported() {
            let _ = self.tx.send(UpdateState::Unsupported { manual });
            return;
        }
        if self.busy.swap(true, Ordering::SeqCst) {
            return;
        }
        let feed = version::update_feed_config();
        let prefer_installer = is_inno_setup_install();
        let busy = Arc::clone(&self.busy);
        let latest = Arc::clone(&self.latest);
        let staged = Arc::clone(&self.staged);
        let tx = self.tx.clone();

        std::thread::Builder::new()
            .name("clip-it-update-check".to_string())
            .spawn(move || {
                log::info!("Checking for updates from v{} (manual={}, local={})",
                    version::VERSION, manual, matches!(feed, UpdateFeedConfig::LocalManifest { .. }));
                let _ = tx.send(UpdateState::Checking { manual });
                let waits: &[u64] = if manual { &[] } else { RETRY_WAITS_SECS };
                let mut result = Err(anyhow!("not attempted"));
                for attempt in 0..=waits.len() {
                    result = fetch_latest_release(&feed);
                    if result.is_ok() || attempt == waits.len() {
                        break;
                    }
                    std::thread::sleep(Duration::from_secs(waits[attempt]));
                }
                match result {
                    Ok(data) => {
                        match parse_release_info_for_feed(
                            &data,
                            manual,
                            &feed,
                            version::VERSION,
                            prefer_installer,
                            true,
                        ) {
                            Ok(Some(info)) => {
                                *latest.lock() = Some((info.clone(), feed.clone()));
                                log::info!(
                                    "Update v{} found ({}); starting background download",
                                    info.version,
                                    info.asset_name
                                );
                                let _ = tx.send(UpdateState::Available(info.clone()));
                                match download_release(&info, &feed, &tx) {
                                    Ok(dest) => {
                                        log::info!(
                                            "Update v{} downloaded and verified at {}",
                                            info.version,
                                            dest.display()
                                        );
                                        let startup_ready = startup::remember(&info, &feed);
                                        *staged.lock() = Some(VerifiedStagedUpdate {
                                            path: dest.clone(),
                                            info: info.clone(),
                                            required_signer_thumbprint: feed
                                                .required_signer_thumbprint()
                                                .map(str::to_string),
                                        });
                                        let _ = tx.send(UpdateState::ReadyToInstall {
                                            startup_ready,
                                            path: dest.to_string_lossy().into_owned(),
                                            version: info.version,
                                            page: info.page,
                                            is_installer: info.is_installer,
                                        });
                                    }
                                    Err(e) => {
                                        log::warn!("Update download/verify failed: {}", e);
                                        let _ = tx.send(UpdateState::Error {
                                            manual,
                                            message: e.to_string(),
                                        });
                                    }
                                }
                            }
                            Ok(None) => {
                                log::info!("No newer release found for v{}", version::VERSION);
                                let _ = tx.send(UpdateState::UpToDate { manual });
                            }
                            Err(e) => {
                                log::warn!("Update metadata rejected: {}", e);
                                let _ = tx.send(UpdateState::Error {
                                    manual,
                                    message: e.to_string(),
                                });
                            }
                        }
                    }
                    Err(e) => {
                        log::warn!("Update check failed: {}", e);
                        let _ = tx.send(UpdateState::Error {
                            manual,
                            message: e.to_string(),
                        });
                    }
                }
                busy.store(false, Ordering::Release);
            })
            .ok();
    }

    /// Manually retry downloading the previously discovered release.
    pub fn download_latest(&self) {
        let Some((info, feed)) = self.latest.lock().clone() else {
            self.check(true);
            return;
        };
        self.start_download(info, feed);
    }

    pub(crate) fn start_download(&self, info: ReleaseInfo, feed: UpdateFeedConfig) -> bool {
        if self.busy.swap(true, Ordering::SeqCst) {
            return false;
        }
        *self.latest.lock() = Some((info.clone(), feed.clone()));
        let busy = Arc::clone(&self.busy);
        let staged = Arc::clone(&self.staged);
        let tx = self.tx.clone();

        let worker = std::thread::Builder::new()
            .name("clip-it-update-download".to_string())
            .spawn(move || {
                match download_release(&info, &feed, &tx) {
                    Ok(dest) => {
                        let startup_ready = startup::remember(&info, &feed);
                        *staged.lock() = Some(VerifiedStagedUpdate {
                            path: dest.clone(),
                            info: info.clone(),
                            required_signer_thumbprint: feed
                                .required_signer_thumbprint()
                                .map(str::to_string),
                        });
                        let _ = tx.send(UpdateState::ReadyToInstall {
                            startup_ready,
                            path: dest.to_string_lossy().into_owned(),
                            version: info.version,
                            page: info.page,
                            is_installer: info.is_installer,
                        });
                    }
                    Err(e) => {
                        log::warn!("Update download/verify failed: {}", e);
                        let _ = tx.send(UpdateState::Error {
                            manual: true,
                            message: e.to_string(),
                        });
                    }
                }
                busy.store(false, Ordering::Release);
            });
        if worker.is_err() {
            self.busy.store(false, Ordering::Release);
            return false;
        }
        true
    }
}

// Keep startup and restart responsive. If offline, the verified package still works.
pub(crate) fn replacement_for(
    feed: &UpdateFeedConfig,
    staged: &str,
    installer: bool,
    manual: bool,
) -> Option<ReleaseInfo> {
    let result = fetch_release(feed, Duration::from_secs(3)).and_then(|data| {
        parse_release_info_for_feed(&data, manual, feed, staged, installer, false)
    });
    result.unwrap_or_else(|e| {
        log::warn!("Could not refresh v{} before install: {}", staged, e);
        None
    })
}

fn fetch_latest_release(feed: &UpdateFeedConfig) -> Result<Value> {
    fetch_release(feed, Duration::from_secs(15))
}

fn fetch_release(feed: &UpdateFeedConfig, timeout: Duration) -> Result<Value> {
    match feed {
        UpdateFeedConfig::LocalManifest { path, .. } => {
            let raw = fs::read_to_string(path)?;
            Ok(serde_json::from_str(&raw)?)
        }
        UpdateFeedConfig::ManifestUrl { url, .. } => {
            let client = reqwest::blocking::Client::builder()
                .timeout(timeout)
                .build()?;
            let resp = client
                .get(url)
                .header("User-Agent", "ClipIt")
                .send()
                .map_err(|_| anyhow!("Couldn't reach the update server. Check your internet connection."))?;
            let status = resp.status();
            if !status.is_success() {
                return Err(anyhow!(
                    "Update server returned an error (HTTP {}). Try again later.",
                    status.as_u16()
                ));
            }
            let val = resp
                .json::<Value>()
                .map_err(|_| anyhow!("Couldn't read update information from the server."))?;
            Ok(val)
        }
        UpdateFeedConfig::GitHubReleases { repo, .. } => {
            if version::is_original_repo(repo) {
                return Err(anyhow!(
                    "blocked original Clip it! repository '{}'",
                    repo
                ));
            }
            let url = format!("https://api.github.com/repos/{}/releases/latest", repo);
            let client = reqwest::blocking::Client::builder()
                .timeout(timeout)
                .build()?;
            let resp = client
                .get(&url)
                .header("Accept", "application/vnd.github+json")
                .header("User-Agent", "ClipIt")
                .send()
                .map_err(|_| anyhow!("Couldn't reach GitHub. Check your internet connection."))?;
            let status = resp.status();
            if !status.is_success() {
                return Err(match status.as_u16() {
                    401 | 403 | 404 => anyhow!(
                        "Automatic checks aren't available for private releases. Download new versions from GitHub."
                    ),
                    429 => anyhow!("Too many update checks. Try again in a few minutes."),
                    code => anyhow!(
                        "Update server returned an error (HTTP {}). Try again later.",
                        code
                    ),
                });
            }
            let val = resp
                .json::<Value>()
                .map_err(|_| anyhow!("Couldn't read release details from GitHub."))?;
            Ok(val)
        }
        UpdateFeedConfig::BlockedOriginalRepo { repo } => Err(anyhow!(
            "blocked legacy upstream repository '{}'",
            repo
        )),
        UpdateFeedConfig::Unconfigured => Err(anyhow!("update feed is not configured")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use once_cell::sync::Lazy;
    use parking_lot::Mutex as TestMutex;
    use serde_json::json;

    static ENV_LOCK: Lazy<TestMutex<()>> = Lazy::new(|| TestMutex::new(()));

    fn sample_sha() -> String {
        "a".repeat(64)
    }

    fn gh_feed() -> UpdateFeedConfig {
        UpdateFeedConfig::GitHubReleases {
            repo: "example/clip-it".to_string(),
            required_signer_thumbprint: None,
        }
    }

    #[test]
    fn test_parse_version_and_release_tags() {
        assert_eq!(parse_version("v0.9.0"), (0, 9, 0));
        assert_eq!(parse_version("clip-it-v2.8.0"), (2, 8, 0));
        assert!(parse_version("v2.10.0") > parse_version("2.9.0"));
        assert_eq!(parse_version("1.2"), (1, 2, 0));
        assert_eq!(clean_version_tag("clip-it-v2.8.0"), "2.8.0");
        assert_eq!(clean_version_tag("v2.8.0"), "2.8.0");
    }

    #[test]
    fn test_rejects_foreign_channel_assets_and_urls() {
        let sha = sample_sha();
        // Foreign executables must never be selected
        let foreign_release = json!({
            "tag_name": "v9.9.9",
            "html_url": "https://github.com/example/clip-it/releases/tag/v9.9.9",
            "assets": [
                {
                    "name": "OtherApp.exe",
                    "browser_download_url": "https://github.com/example/clip-it/releases/download/v9.9.9/OtherApp.exe",
                    "size": 100,
                    "digest": format!("sha256:{}", sha)
                }
            ]
        });
        let err = parse_release_info_for_feed(&foreign_release, true, &gh_feed(), "2.8.0", true, false)
            .unwrap_err();
        assert!(err.to_string().contains("cross-channel"));

        // Wrong channel field in manifest is rejected
        let wrong_channel = json!({
            "channel": "other-channel",
            "version": "9.9.9",
            "assets": [{
                "name": "ClipIt-9.9.9.exe",
                "browser_download_url": "https://updates.example.com/ClipIt-9.9.9.exe",
                "size": 200,
                "sha256": sha
            }]
        });
        let mfeed = UpdateFeedConfig::ManifestUrl {
            url: "https://updates.example.com/manifest.json".to_string(),
            required_signer_thumbprint: None,
        };
        assert!(
            parse_release_info_for_feed(&wrong_channel, true, &mfeed, "2.8.0", false, false)
                .is_err()
        );

        // URL pointing at legacy upstream Bryson-he/laugh-clipper repo is blocked
        let cross_url = json!({
            "channel": "clip-it",
            "version": "9.9.9",
            "assets": [{
                "name": "ClipIt-9.9.9.exe",
                "browser_download_url": "https://github.com/Bryson-he/laugh-clipper/releases/download/v9.9.9/ClipIt-9.9.9.exe",
                "size": 200,
                "sha256": sha
            }]
        });
        assert!(
            parse_release_info_for_feed(&cross_url, true, &mfeed, "2.8.0", false, false).is_err()
        );
    }

    #[test]
    fn test_rejects_missing_sha256_and_insecure_remote_urls() {
        let no_sha = json!({
            "tag_name": "v9.9.9",
            "assets": [{
                "name": "ClipIt-Setup-9.9.9.exe",
                "browser_download_url": "https://github.com/example/clip-it/releases/download/v9.9.9/ClipIt-Setup-9.9.9.exe",
                "size": 200
            }]
        });
        let err = parse_release_info_for_feed(&no_sha, true, &gh_feed(), "2.8.0", true, false)
            .unwrap_err();
        assert!(err.to_string().contains("SHA-256"));

        let sha = sample_sha();
        let mfeed = UpdateFeedConfig::ManifestUrl {
            url: "https://updates.example.com/manifest.json".to_string(),
            required_signer_thumbprint: None,
        };
        let http_asset = json!({
            "channel": "clip-it",
            "version": "9.9.9",
            "assets": [{
                "name": "ClipIt-9.9.9.exe",
                "browser_download_url": "http://updates.example.com/ClipIt-9.9.9.exe",
                "size": 200,
                "sha256": sha
            }]
        });
        assert!(
            parse_release_info_for_feed(&http_asset, true, &mfeed, "2.8.0", false, false).is_err()
        );

        let file_asset_from_https = json!({
            "channel": "clip-it",
            "version": "9.9.9",
            "assets": [{
                "name": "ClipIt-9.9.9.exe",
                "browser_download_url": "file:///C:/Windows/System32/cmd.exe",
                "size": 200,
                "sha256": sha
            }]
        });
        assert!(
            parse_release_info_for_feed(&file_asset_from_https, true, &mfeed, "2.8.0", false, false)
                .is_err()
        );
    }

    #[test]
    fn test_asset_picker_matches_install_mode() {
        let sha = sample_sha();
        let data = json!({
            "tag_name": "v9.9.9",
            "html_url": "https://github.com/example/clip-it/releases/tag/v9.9.9",
            "assets": [
                {
                    "name": "ClipIt-9.9.9.exe",
                    "browser_download_url": "https://github.com/example/clip-it/releases/download/v9.9.9/ClipIt-9.9.9.exe",
                    "size": 100,
                    "digest": format!("sha256:{}", sha)
                },
                {
                    "name": "ClipIt-Setup-9.9.9.exe",
                    "browser_download_url": "https://github.com/example/clip-it/releases/download/v9.9.9/ClipIt-Setup-9.9.9.exe",
                    "size": 200,
                    "digest": format!("sha256:{}", sha)
                }
            ]
        });

        let inst = parse_release_info_for_feed(&data, false, &gh_feed(), "2.8.0", true, false)
            .unwrap()
            .expect("should select installer for Inno Setup install");
        assert_eq!(inst.version, "9.9.9");
        assert_eq!(inst.asset_name, "ClipIt-Setup-9.9.9.exe");
        assert!(inst.is_installer);

        let portable =
            parse_release_info_for_feed(&data, false, &gh_feed(), "2.8.0", false, false)
                .unwrap()
                .expect("should select standalone for portable install");
        assert_eq!(portable.version, "9.9.9");
        assert_eq!(portable.asset_name, "ClipIt-9.9.9.exe");
        assert!(!portable.is_installer);
    }

    #[test]
    fn preinstall_refresh_skips_intermediate_versions_and_handles_offline() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("manifest.json");
        let feed = UpdateFeedConfig::LocalManifest {
            path: path.clone(),
            required_signer_thumbprint: None,
        };
        assert!(replacement_for(&feed, "2.24.6", true, false).is_none());
        let mut data = json!({
            "channel": version::UPDATE_CHANNEL,
            "version": "2.24.10",
            "assets": [{
                "name": "ClipIt-Setup-2.24.10.exe",
                "browser_download_url": tmp.path().join("ClipIt-Setup-2.24.10.exe"),
                "sha256": sample_sha()
            }]
        });
        fs::write(&path, data.to_string()).unwrap();
        for manual in [false, true] {
            let next = replacement_for(&feed, "2.24.6", true, manual).unwrap();
            assert_eq!(next.version, "2.24.10");
            assert_eq!(next.manual, manual);
            assert!(next.is_installer);
            assert!(replacement_for(&feed, "2.24.10", true, manual).is_none());
            assert!(replacement_for(&feed, "2.24.11", true, manual).is_none());
        }
        data["assets"][0]["sha256"] = json!("invalid");
        fs::write(&path, data.to_string()).unwrap();
        assert!(replacement_for(&feed, "2.24.6", true, true).is_none());
    }

    #[test]
    fn test_installer_only_github_release_uses_native_digest() {
        let sha = sample_sha();
        let data = json!({
            "tag_name": "v2.17.2",
            "html_url": "https://github.com/Aplex1234/Clip-It-Software/releases/tag/v2.17.2",
            "assets": [
                {
                    "name": "ClipIt-Setup-2.17.2.exe",
                    "browser_download_url": "https://github.com/Aplex1234/Clip-It-Software/releases/download/v2.17.2/ClipIt-Setup-2.17.2.exe",
                    "size": 80106051,
                    "digest": format!("sha256:{}", sha)
                }
            ]
        });

        for prefer_installer in [true, false] {
            let info = parse_release_info_for_feed(
                &data,
                true,
                &gh_feed(),
                "2.17.1",
                prefer_installer,
                false,
            )
            .unwrap()
            .expect("should parse installer-only GitHub release");
            assert_eq!(info.version, "2.17.2");
            assert_eq!(info.asset_name, "ClipIt-Setup-2.17.2.exe");
            assert_eq!(info.sha256, sha);
            assert!(info.is_installer);
        }
    }

    #[test]
    fn test_parse_sha256sums_companion_file() {
        let h1 = "1".repeat(64);
        let h2 = "2".repeat(64);
        let text = format!(
            "# checksums\n{}  ClipIt-Setup-2.8.0.exe\n{} *dist/ClipIt-2.8.0.exe\n",
            h1, h2
        );
        assert_eq!(
            parse_sha256sums_for_asset(&text, "ClipIt-Setup-2.8.0.exe").as_deref(),
            Some(h1.as_str())
        );
        assert_eq!(
            parse_sha256sums_for_asset(&text, "ClipIt-2.8.0.exe").as_deref(),
            Some(h2.as_str())
        );
        assert!(parse_sha256sums_for_asset(&text, "Other.exe").is_none());
    }

    #[test]
    fn test_pe_and_version_info_rejects_foreign_and_accepts_app() {
        let tmp = tempfile::tempdir().unwrap();
        let junk = tmp.path().join("ClipIt-9.9.9.exe");
        fs::write(&junk, b"not a windows pe binary").unwrap();
        assert!(verify_pe_app_identity(&junk, false).is_err());

        // Arbitrary Windows system executable must be rejected
        let cmd_exe = Path::new(r"C:\Windows\System32\cmd.exe");
        if cmd_exe.is_file() {
            assert!(
                verify_pe_app_identity(cmd_exe, false).is_err(),
                "cmd.exe must be rejected as non-Clip it! binary"
            );
        }

        // Genuine Clip it! binary (read-only check if present) passes identity check
        let app_exe = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("release")
            .join("clip-it.exe");
        if app_exe.is_file() {
            verify_pe_app_identity(&app_exe, false)
                .expect("genuine clip-it.exe should pass PE identity check");
        }
    }

    pub(super) fn compile_fixture_exe(dir: &Path, name: &str, source: &str) -> PathBuf {
        let src_path = dir.join(format!("{}.rs", name));
        let exe_path = dir.join(format!("{}.exe", name));
        fs::write(&src_path, source).unwrap();
        let status = Command::new("rustc")
            .args([
                "--edition=2021",
                "--crate-name",
                "clip_it_update_fixture",
                "-C",
                "debuginfo=0",
                "-o",
            ])
            .arg(&exe_path)
            .arg(&src_path)
            .status()
            .expect("rustc must be available for local E2E fixture test");
        assert!(status.success(), "failed to compile fixture {}", name);
        exe_path
    }

    pub(super) fn wait_for_file(path: &Path, timeout: Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        while std::time::Instant::now() < deadline {
            if path.is_file() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    }

    #[test]
    fn test_local_e2e_swap_and_restart_with_expendable_fixtures() {
        let tmp = tempfile::tempdir().unwrap();
        let install_dir = tmp.path().join("install");
        let stage_dir = tmp.path().join("stage");
        let scripts_dir = tmp.path().join("scripts");
        fs::create_dir_all(&install_dir).unwrap();
        fs::create_dir_all(&stage_dir).unwrap();
        fs::create_dir_all(&scripts_dir).unwrap();

        let marker_v2 = tmp.path().join("v2-started.txt");
        let status_file = scripts_dir.join(LAST_APPLY_RESULT_FILE);

        // v1 sleeps briefly while holding an OS handle on itself, then exits cleanly
        let v1_src = r#"
            fn main() {
                let args: Vec<String> = std::env::args().collect();
                if args.iter().any(|a| a == "--hold") {
                    std::thread::sleep(std::time::Duration::from_millis(350));
                }
            }
        "#;
        let v2_src = format!(
            r#"
            fn main() {{
                std::fs::write(r"{}", "v2-launched-ok").unwrap();
                std::thread::sleep(std::time::Duration::from_millis(1800));
            }}
            "#,
            marker_v2.display()
        );

        let target_exe = compile_fixture_exe(&install_dir, "clip-it-fixture", v1_src);
        let staged_v2 = compile_fixture_exe(&stage_dir, "ClipIt-99.0.1", &v2_src);
        let v2_sha = compute_sha256(&staged_v2).unwrap();

        // Spawn v1 so the target executable is actively locked by a running process
        let mut child = Command::new(&target_exe)
            .arg("--hold")
            .spawn()
            .expect("spawn v1 fixture");
        let v1_pid = child.id();

        spawn_standalone_swap_script_for_target(
            v1_pid,
            &staged_v2,
            &target_exe,
            &v2_sha,
            "99.0.1",
            &status_file,
            &scripts_dir,
            &[],
        )
        .expect("spawn swap helper");

        let _ = child.wait();

        assert!(
            wait_for_file(&status_file, Duration::from_secs(15)),
            "swap helper should write status file"
        );
        assert!(
            wait_for_file(&marker_v2, Duration::from_secs(5)),
            "updated v2 binary should have been relaunched"
        );
        assert_eq!(fs::read_to_string(&marker_v2).unwrap(), "v2-launched-ok");
        assert_eq!(compute_sha256(&target_exe).unwrap(), v2_sha);

        let result: UpdateApplyResult =
            serde_json::from_str(&fs::read_to_string(&status_file).unwrap()).unwrap();
        assert_eq!(result.status, "applied");
        assert_eq!(result.target_version, "99.0.1");
        assert!(!staged_v2.exists(), "staged payload should be cleaned up");
    }

    #[test]
    fn test_local_e2e_rollback_when_new_binary_crashes_on_startup() {
        let tmp = tempfile::tempdir().unwrap();
        let install_dir = tmp.path().join("install");
        let stage_dir = tmp.path().join("stage");
        let scripts_dir = tmp.path().join("scripts");
        fs::create_dir_all(&install_dir).unwrap();
        fs::create_dir_all(&stage_dir).unwrap();
        fs::create_dir_all(&scripts_dir).unwrap();

        let marker_v1 = tmp.path().join("v1-restored.txt");
        let status_file = scripts_dir.join(LAST_APPLY_RESULT_FILE);

        let v1_src = format!(
            r#"
            fn main() {{
                let args: Vec<String> = std::env::args().collect();
                if args.iter().any(|a| a == "--hold") {{
                    std::thread::sleep(std::time::Duration::from_millis(250));
                }} else {{
                    std::fs::write(r"{}", "v1-restored-ok").unwrap();
                }}
            }}
            "#,
            marker_v1.display()
        );
        // Crashing v2 binary exits immediately with non-zero code 42
        let v2_crash_src = r#"
            fn main() {
                std::process::exit(42);
            }
        "#;

        let target_exe = compile_fixture_exe(&install_dir, "clip-it-fixture", &v1_src);
        let v1_sha = compute_sha256(&target_exe).unwrap();
        let staged_v2 = compile_fixture_exe(&stage_dir, "ClipIt-99.0.2", v2_crash_src);
        let v2_sha = compute_sha256(&staged_v2).unwrap();

        let mut child = Command::new(&target_exe).arg("--hold").spawn().unwrap();
        let v1_pid = child.id();

        spawn_standalone_swap_script_for_target(
            v1_pid,
            &staged_v2,
            &target_exe,
            &v2_sha,
            "99.0.2",
            &status_file,
            &scripts_dir,
            &[],
        )
        .expect("spawn swap helper");

        let _ = child.wait();

        assert!(
            wait_for_file(&status_file, Duration::from_secs(15)),
            "helper should report rollback status"
        );
        assert!(
            wait_for_file(&marker_v1, Duration::from_secs(5)),
            "restored v1 binary should be relaunched after rollback"
        );
        assert_eq!(fs::read_to_string(&marker_v1).unwrap(), "v1-restored-ok");
        assert_eq!(
            compute_sha256(&target_exe).unwrap(),
            v1_sha,
            "target binary must match original v1 after rollback"
        );

        let result: UpdateApplyResult =
            serde_json::from_str(&fs::read_to_string(&status_file).unwrap()).unwrap();
        assert_eq!(result.status, "rolled_back");
        assert!(result.message.contains("42"));
    }

    #[test]
    fn test_local_e2e_preserves_original_when_staged_file_tampered() {
        let tmp = tempfile::tempdir().unwrap();
        let install_dir = tmp.path().join("install");
        let stage_dir = tmp.path().join("stage");
        let scripts_dir = tmp.path().join("scripts");
        fs::create_dir_all(&install_dir).unwrap();
        fs::create_dir_all(&stage_dir).unwrap();
        fs::create_dir_all(&scripts_dir).unwrap();

        let marker_v1 = tmp.path().join("v1-preserved.txt");
        let status_file = scripts_dir.join(LAST_APPLY_RESULT_FILE);

        let v1_src = format!(
            r#"
            fn main() {{
                let args: Vec<String> = std::env::args().collect();
                if args.iter().any(|a| a == "--hold") {{
                    std::thread::sleep(std::time::Duration::from_millis(200));
                }} else {{
                    std::fs::write(r"{}", "v1-preserved-ok").unwrap();
                }}
            }}
            "#,
            marker_v1.display()
        );
        let target_exe = compile_fixture_exe(&install_dir, "clip-it-fixture", &v1_src);
        let v1_sha = compute_sha256(&target_exe).unwrap();

        let staged = stage_dir.join("ClipIt-99.0.3.exe");
        fs::write(&staged, b"tampered-bytes").unwrap();
        let wrong_expected_sha = "b".repeat(64);

        let mut child = Command::new(&target_exe).arg("--hold").spawn().unwrap();
        let v1_pid = child.id();

        spawn_standalone_swap_script_for_target(
            v1_pid,
            &staged,
            &target_exe,
            &wrong_expected_sha,
            "99.0.3",
            &status_file,
            &scripts_dir,
            &[],
        )
        .expect("spawn swap helper");

        let _ = child.wait();

        assert!(wait_for_file(&status_file, Duration::from_secs(15)));
        assert!(wait_for_file(&marker_v1, Duration::from_secs(5)));
        assert_eq!(compute_sha256(&target_exe).unwrap(), v1_sha);

        let result: UpdateApplyResult =
            serde_json::from_str(&fs::read_to_string(&status_file).unwrap()).unwrap();
        assert_eq!(result.status, "verification_failed");
    }

    #[test]
    fn test_updater_full_check_download_and_stage_with_local_manifest() {
        let _guard = ENV_LOCK.lock();

        // Use a read-only copy of the real Clip it! binary so full PE VersionInfo verification runs
        let real_app = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("release")
            .join("clip-it.exe");
        if !real_app.is_file() {
            return;
        }

        let tmp = tempfile::tempdir().unwrap();
        let appdata = tmp.path().join("appdata");
        fs::create_dir_all(&appdata).unwrap();

        let fixture_pkg = tmp.path().join("ClipIt-99.1.0.exe");
        fs::copy(&real_app, &fixture_pkg).unwrap();
        let pkg_sha = compute_sha256(&fixture_pkg).unwrap();
        let pkg_size = fs::metadata(&fixture_pkg).unwrap().len();

        let manifest_path = tmp.path().join("clip-it-manifest.json");
        let manifest = json!({
            "schema_version": 1,
            "channel": "clip-it",
            "app_id": "ClipIt.App",
            "version": "99.1.0",
            "tag_name": "v99.1.0",
            "html_url": "https://example.invalid/v99.1.0",
            "assets": [{
                "name": "ClipIt-99.1.0.exe",
                "kind": "standalone",
                "browser_download_url": fixture_pkg.to_string_lossy().into_owned(),
                "size": pkg_size,
                "sha256": pkg_sha
            }]
        });
        fs::write(&manifest_path, manifest.to_string()).unwrap();

        let prev_appdata = std::env::var_os("APPDATA");
        let prev_manifest = std::env::var_os("CLIP_IT_UPDATE_MANIFEST");
        std::env::set_var("APPDATA", &appdata);
        std::env::set_var("CLIP_IT_UPDATE_MANIFEST", &manifest_path);

        let (tx, rx) = crossbeam_channel::unbounded();
        let updater = Updater::new(tx);
        assert!(Updater::supported());
        updater.check(true);

        let mut ready_path = None;
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        while std::time::Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(UpdateState::ReadyToInstall {
                    path,
                    version,
                    is_installer,
                    ..
                }) => {
                    assert_eq!(version, "99.1.0");
                    assert!(!is_installer);
                    ready_path = Some(path);
                    break;
                }
                Ok(UpdateState::Error { message, .. }) => {
                    panic!("unexpected updater error: {}", message);
                }
                Ok(_) => {}
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                Err(_) => break,
            }
        }

        let staged_path = ready_path.expect("updater should reach ReadyToInstall");
        let verified = updater
            .verified_staged_for(&staged_path)
            .expect("staged metadata should be tracked by Updater");
        assert_eq!(verified.info.sha256, pkg_sha);
        assert!(
            Path::new(&staged_path).starts_with(appdata.join(version::APP_NAME).join("updates")),
            "package must be staged inside Clip it!'s AppData updates folder"
        );
        verify_download(Path::new(&staged_path), &verified.info)
            .expect("re-verification of staged package should succeed");

        match prev_appdata {
            Some(v) => std::env::set_var("APPDATA", v),
            None => std::env::remove_var("APPDATA"),
        }
        match prev_manifest {
            Some(v) => std::env::set_var("CLIP_IT_UPDATE_MANIFEST", v),
            None => std::env::remove_var("CLIP_IT_UPDATE_MANIFEST"),
        }
    }
}
