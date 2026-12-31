use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

// A local test runs the normal recorder and editor with a separate Windows profile.
pub const LOCAL_TEST: bool = cfg!(feature = "local-test");
pub const BRAND_NAME: &str = "Clip it!";
pub const PREVIEW: bool = cfg!(feature = "preview-build");
pub const DEV_BUILD: bool = cfg!(feature = "dev-build");
/// The Microsoft Store installs updates itself and rejects apps that do it another way.
pub const STORE: bool = cfg!(feature = "store-build");
pub const APP_NAME: &str = if PREVIEW {
    "Clip it! Preview"
} else if DEV_BUILD {
    "Clip it! Dev"
} else if LOCAL_TEST {
    "Clip it! V2.21 Test"
} else {
    BRAND_NAME
};
pub const APP_ID: &str = if PREVIEW {
    "ClipIt.Preview"
} else if DEV_BUILD {
    "ClipIt.Dev"
} else if LOCAL_TEST {
    "ClipIt.Test.V221"
} else {
    "ClipIt.App"
};
pub const UPDATE_CHANNEL: &str = "clip-it";
pub const ORIGINAL_REPO: &str = "Bryson-he/laugh-clipper";
pub const PRODUCT_INTERNAL_NAME: &str = "ClipIt";
pub const PRODUCT_ORIGINAL_FILENAME: &str = "clip-it.exe";
pub const ALLOW_RELEASE_UPDATES: bool = !LOCAL_TEST && !DEV_BUILD && !PREVIEW && !STORE;

pub const VERSION: &str = match option_env!("CLIP_IT_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};

/// Public releases repository used for automatic updates.
/// Never defaults to the legacy upstream `Bryson-he/laugh-clipper` repository.
pub const DEFAULT_REPO: &str = "Aplex1234/Clip-It-Software";
pub const REPO: &str = match option_env!("CLIP_IT_REPO") {
    Some(r) => r,
    None => DEFAULT_REPO,
};
pub const FEED_URL: &str = match option_env!("CLIP_IT_FEED_URL") {
    Some(u) => u,
    None => "",
};
pub const SIGNER_THUMBPRINT: &str = match option_env!("CLIP_IT_SIGNER_THUMBPRINT") {
    Some(t) => t,
    None => "",
};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum UpdateFeedConfig {
    GitHubReleases {
        repo: String,
        required_signer_thumbprint: Option<String>,
    },
    ManifestUrl {
        url: String,
        required_signer_thumbprint: Option<String>,
    },
    LocalManifest {
        path: PathBuf,
        required_signer_thumbprint: Option<String>,
    },
    BlockedOriginalRepo {
        repo: String,
    },
    Unconfigured,
}

impl UpdateFeedConfig {
    pub fn is_configured(&self) -> bool {
        matches!(
            self,
            UpdateFeedConfig::GitHubReleases { .. }
                | UpdateFeedConfig::ManifestUrl { .. }
                | UpdateFeedConfig::LocalManifest { .. }
        )
    }

    pub fn required_signer_thumbprint(&self) -> Option<&str> {
        match self {
            UpdateFeedConfig::GitHubReleases {
                required_signer_thumbprint,
                ..
            }
            | UpdateFeedConfig::ManifestUrl {
                required_signer_thumbprint,
                ..
            }
            | UpdateFeedConfig::LocalManifest {
                required_signer_thumbprint,
                ..
            } => required_signer_thumbprint.as_deref(),
            _ => None,
        }
    }
}

pub fn is_original_repo(repo: &str) -> bool {
    let norm = repo.trim().trim_matches('/');
    norm.eq_ignore_ascii_case(ORIGINAL_REPO)
}

pub fn is_valid_github_repo(repo: &str) -> bool {
    let norm = repo.trim().trim_matches('/');
    if norm.is_empty() || is_original_repo(norm) || norm.contains("..") {
        return false;
    }
    let Some((owner, name)) = norm.split_once('/') else {
        return false;
    };
    if owner.is_empty() || name.is_empty() || name.contains('/') {
        return false;
    }
    let valid_seg = |s: &str| {
        s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    valid_seg(owner) && valid_seg(name)
}

pub fn is_loopback_http_url(url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(url.trim()) else {
        return false;
    };
    // `http://127.0.0.1:x@example.com` really points at example.com.
    url.scheme() == "http"
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
}

pub fn is_allowed_remote_feed_url(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("bryson-he/laugh-clipper") {
        return false;
    }
    lower.starts_with("https://") || is_loopback_http_url(trimmed)
}

pub fn normalize_thumbprint(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if cleaned.len() == 40 || cleaned.len() == 64 {
        Some(cleaned)
    } else {
        None
    }
}

fn env_signer_thumbprint() -> Option<String> {
    if let Ok(v) = std::env::var("CLIP_IT_SIGNER_THUMBPRINT") {
        if let Some(tp) = normalize_thumbprint(&v) {
            return Some(tp);
        }
    }
    normalize_thumbprint(SIGNER_THUMBPRINT)
}

/// Parse an `update-feed.json` document.
/// Strictly requires `"channel": "clip-it"` and blocks the legacy upstream repo.
pub fn parse_feed_config_json(raw: &str) -> Result<UpdateFeedConfig, String> {
    let val: Value = serde_json::from_str(raw).map_err(|e| format!("invalid JSON: {}", e))?;
    let obj = val
        .as_object()
        .ok_or_else(|| "feed config must be a JSON object".to_string())?;
    let channel = obj
        .get("channel")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if channel != UPDATE_CHANNEL {
        return Err(format!(
            "feed config channel '{}' does not match '{}'",
            channel, UPDATE_CHANNEL
        ));
    }

    let signer = obj
        .get("signer_thumbprint")
        .and_then(Value::as_str)
        .and_then(normalize_thumbprint)
        .or_else(env_signer_thumbprint);

    if let Some(raw_path) = obj
        .get("manifest_path")
        .and_then(Value::as_str)
        .map(str::trim)
    {
        let path = PathBuf::from(raw_path);
        if !path.is_absolute() {
            return Err("manifest_path must be an absolute local file path".to_string());
        }
        return Ok(UpdateFeedConfig::LocalManifest {
            path,
            required_signer_thumbprint: signer,
        });
    }

    if let Some(feed_url) = obj.get("feed_url").and_then(Value::as_str).map(str::trim) {
        if !feed_url.is_empty() {
            if is_allowed_remote_feed_url(feed_url) {
                return Ok(UpdateFeedConfig::ManifestUrl {
                    url: feed_url.to_string(),
                    required_signer_thumbprint: signer,
                });
            }
            return Err(format!("invalid or blocked feed_url '{}'", feed_url));
        }
    }

    if let Some(repo) = obj.get("repo").and_then(Value::as_str).map(str::trim) {
        let norm = repo.trim_matches('/');
        if !norm.is_empty() {
            if is_original_repo(norm) {
                return Ok(UpdateFeedConfig::BlockedOriginalRepo {
                    repo: norm.to_string(),
                });
            }
            if is_valid_github_repo(norm) {
                return Ok(UpdateFeedConfig::GitHubReleases {
                    repo: norm.to_string(),
                    required_signer_thumbprint: signer,
                });
            }
            return Err(format!("invalid GitHub repository '{}'", norm));
        }
    }

    Ok(UpdateFeedConfig::Unconfigured)
}

fn load_feed_config_file(path: &Path) -> Option<UpdateFeedConfig> {
    let raw = fs::read_to_string(path).ok()?;
    match parse_feed_config_json(&raw) {
        Ok(UpdateFeedConfig::Unconfigured) => None,
        Ok(cfg) => Some(cfg),
        Err(e) => {
            log::warn!("Ignoring invalid update feed {}: {}", path.display(), e);
            None
        }
    }
}

/// Resolve the update feed configuration.
/// Priority:
/// 1. `CLIP_IT_UPDATE_MANIFEST` env var (HTTPS, loopback HTTP, or local manifest file)
/// 2. `CLIP_IT_FEED_URL` env var (HTTPS or loopback HTTP manifest URL)
/// 3. `CLIP_IT_REPO` env var (GitHub `owner/repo`, blocking `Bryson-he/laugh-clipper`)
/// 4. Packaged `base_dir()/update-feed.json` or user `%APPDATA%\Clip it!\update-feed.json`
/// 5. Compile-time `CLIP_IT_FEED_URL`
/// 6. Compile-time `CLIP_IT_REPO`
pub fn update_feed_config() -> UpdateFeedConfig {
    let default_signer = env_signer_thumbprint();

    if let Ok(manifest) = std::env::var("CLIP_IT_UPDATE_MANIFEST") {
        let m = manifest.trim();
        if !m.is_empty() {
            if m.starts_with("http://") || m.starts_with("https://") {
                if is_allowed_remote_feed_url(m) {
                    return UpdateFeedConfig::ManifestUrl {
                        url: m.to_string(),
                        required_signer_thumbprint: default_signer,
                    };
                }
            } else {
                return UpdateFeedConfig::LocalManifest {
                    path: PathBuf::from(m),
                    required_signer_thumbprint: default_signer,
                };
            }
        }
    }

    if let Ok(feed_url) = std::env::var("CLIP_IT_FEED_URL") {
        let u = feed_url.trim();
        if is_allowed_remote_feed_url(u) {
            return UpdateFeedConfig::ManifestUrl {
                url: u.to_string(),
                required_signer_thumbprint: default_signer,
            };
        }
    }

    if let Ok(env_repo) = std::env::var("CLIP_IT_REPO") {
        let norm = env_repo.trim().trim_matches('/');
        if !norm.is_empty() {
            if is_original_repo(norm) {
                return UpdateFeedConfig::BlockedOriginalRepo {
                    repo: norm.to_string(),
                };
            }
            if is_valid_github_repo(norm) {
                return UpdateFeedConfig::GitHubReleases {
                    repo: norm.to_string(),
                    required_signer_thumbprint: default_signer,
                };
            }
        }
    }

    for cfg_path in [feed_config_path(), user_feed_config_path()] {
        if let Some(cfg) = load_feed_config_file(&cfg_path) {
            return cfg;
        }
    }

    let built_feed = FEED_URL.trim();
    if is_allowed_remote_feed_url(built_feed) {
        return UpdateFeedConfig::ManifestUrl {
            url: built_feed.to_string(),
            required_signer_thumbprint: default_signer,
        };
    }

    let built_repo = REPO.trim().trim_matches('/');
    if !built_repo.is_empty() {
        if is_original_repo(built_repo) {
            return UpdateFeedConfig::BlockedOriginalRepo {
                repo: built_repo.to_string(),
            };
        }
        if is_valid_github_repo(built_repo) {
            return UpdateFeedConfig::GitHubReleases {
                repo: built_repo.to_string(),
                required_signer_thumbprint: default_signer,
            };
        }
    }

    UpdateFeedConfig::Unconfigured
}

/// Whether we appear to be running from an installed/packaged directory
/// (i.e. assets/icon.png sits right next to the executable, not inside target/debug).
pub fn is_packaged() -> bool {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let in_target = dir
                .components()
                .any(|c| c.as_os_str().eq_ignore_ascii_case("target"));
            if !in_target && dir.join("assets").join("icon.png").is_file() {
                return true;
            }
        }
    }
    false
}

/// Base directory where bundled resources (`assets/`, `models/`, `release-notes/`) live.
pub fn base_dir() -> PathBuf {
    let exe = std::env::current_exe().unwrap_or_default();
    let dir = exe.parent().unwrap_or(Path::new("."));
    if dir.join("assets").is_dir() || dir.join("models").is_dir() {
        return dir.to_path_buf();
    }
    // The source folder is only for builds run straight from Cargo's output folder.
    let from_cargo = cfg!(debug_assertions)
        || dir
            .components()
            .any(|c| c.as_os_str().eq_ignore_ascii_case("target"));
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    if from_cargo && (manifest.join("assets").is_dir() || manifest.join("models").is_dir()) {
        return manifest;
    }
    // Never the folder Clip it! was started from. Someone else may control what is in it.
    dir.to_path_buf()
}

/// Resolve a bundled resource path relative to `base_dir()`.
pub fn resource(rel: &str) -> PathBuf {
    base_dir().join(rel)
}

pub fn design_preview() -> bool {
    #[cfg(debug_assertions)]
    {
        static ACTIVE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        return *ACTIVE.get_or_init(|| std::env::args_os().any(|arg| arg == "--design-preview"));
    }
    #[cfg(not(debug_assertions))]
    false
}

pub fn window_title() -> &'static str {
    if design_preview() {
        "Clip it! | V2.21 Design Preview"
    } else {
        APP_NAME
    }
}

/// If a portable marker file (`portable.txt`, `portable`, or `.portable`) sits next to the
/// executable, return the portable `data` folder inside that directory.
pub(crate) fn portable_data_dir_for(exe_dir: &Path) -> Option<PathBuf> {
    if exe_dir.join("portable.txt").is_file()
        || exe_dir.join("portable").is_file()
        || exe_dir.join(".portable").is_file()
    {
        Some(exe_dir.join("data"))
    } else {
        None
    }
}

/// Whether Clip it! is running in portable mode (settings, history, logs, and models stored
/// in a `data` subfolder next to the executable instead of `%APPDATA%`).
pub fn is_portable() -> bool {
    if STORE || PREVIEW || LOCAL_TEST || design_preview() || cfg!(test) {
        return false;
    }
    static PORTABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *PORTABLE.get_or_init(|| {
        std::env::current_exe()
            .ok()
            .and_then(|e| e.parent().and_then(portable_data_dir_for))
            .is_some()
    })
}

/// Per-user profile directory, isolated for the local design preview or portable mode.
pub fn data_dir() -> PathBuf {
    if design_preview() {
        return PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/design-preview");
    }
    // Dev shares the installed Library; Preview and local tests have a private profile.
    let profile = if PREVIEW || LOCAL_TEST {
        APP_NAME
    } else {
        BRAND_NAME
    };
    // Tests must never read or save the real Library and settings.
    #[cfg(test)]
    return test_root(std::env::var_os("APPDATA")).join(profile);
    #[cfg(not(test))]
    {
        if is_portable() {
            if let Ok(exe) = std::env::current_exe() {
                if let Some(dir) = exe.parent().and_then(portable_data_dir_for) {
                    return dir;
                }
            }
        }
        if let Some(appdata) = std::env::var_os("APPDATA") {
            if !appdata.is_empty() {
                return PathBuf::from(appdata).join(profile);
            }
        }
        if let Some(base) = directories::BaseDirs::new() {
            return base.config_dir().join(profile);
        }
        PathBuf::from(".").join(profile)
    }
}

/// Temp folders only, whatever APPDATA says.
#[cfg(test)]
fn test_root(appdata: Option<std::ffi::OsString>) -> PathBuf {
    let temp = std::env::temp_dir();
    appdata
        .map(PathBuf::from)
        .filter(|dir| dir.starts_with(&temp))
        .unwrap_or_else(|| temp.join(format!("clip-it-tests-{}", std::process::id())))
}

/// Per-user staging directory for verified update packages and apply logs.
pub fn updates_dir() -> PathBuf {
    data_dir().join("updates")
}

/// Packaged feed configuration file next to the app (`<base_dir>/update-feed.json`).
pub fn feed_config_path() -> PathBuf {
    base_dir().join("update-feed.json")
}

/// User-level feed configuration file (`%APPDATA%\Clip it!\update-feed.json`).
pub fn user_feed_config_path() -> PathBuf {
    data_dir().join("update-feed.json")
}

pub fn log_path() -> PathBuf {
    data_dir().join("clip_it.log")
}

pub fn history_path() -> PathBuf {
    data_dir().join("history.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A test once saved over the real Library, which lost every clip's title.
    #[test]
    fn tests_never_use_the_real_profile() {
        let temp = std::env::temp_dir();
        let real = directories::BaseDirs::new()
            .unwrap()
            .config_dir()
            .to_owned();
        for appdata in [Some(real.clone().into_os_string()), None, Some("".into())] {
            let root = test_root(appdata);
            assert!(root.starts_with(&temp) && root != real, "{root:?}");
        }
        let own = temp.join("one-test");
        assert_eq!(test_root(Some(own.clone().into())), own);
        for path in [data_dir(), history_path(), log_path(), updates_dir()] {
            assert!(path.starts_with(&temp), "{path:?}");
        }
    }

    #[test]
    fn loopback_check_reads_the_real_host() {
        for ok in [
            "http://127.0.0.1",
            "http://127.0.0.1:8080/a",
            "http://LOCALHOST/a",
            "http://[::1]:9/a",
        ] {
            assert!(is_loopback_http_url(ok), "{ok}");
        }
        for bad in [
            "http://127.0.0.1:x@example.com/a",
            "http://localhost:80@example.com",
            "http://localhost@example.com",
            "http://127.0.0.1.example.com",
            "http://example.com/127.0.0.1",
            "https://127.0.0.1",
            "ftp://127.0.0.1",
            "127.0.0.1",
        ] {
            assert!(!is_loopback_http_url(bad), "{bad}");
        }
    }

    #[test]
    fn test_user_feed_accepts_an_absolute_local_manifest() {
        let path = PathBuf::from(r"C:\ClipIt Releases\clip-it-manifest.json");
        let config = serde_json::json!({
            "channel": UPDATE_CHANNEL,
            "manifest_path": path,
        });
        assert_eq!(
            parse_feed_config_json(&config.to_string()).unwrap(),
            UpdateFeedConfig::LocalManifest {
                path,
                required_signer_thumbprint: None
            }
        );
        assert!(
            parse_feed_config_json(r#"{"channel":"clip-it","manifest_path":"manifest.json"}"#)
                .is_err()
        );
    }

    #[test]
    fn test_original_repo_is_blocked() {
        assert!(is_original_repo("Bryson-he/laugh-clipper"));
        assert!(is_original_repo("bryson-he/LAUGH-CLIPPER"));
        assert!(is_original_repo(" /Bryson-he/laugh-clipper/ "));
        assert!(!is_valid_github_repo("Bryson-he/laugh-clipper"));
        assert!(!is_valid_github_repo("bryson-he/laugh-clipper"));
    }

    #[test]
    fn test_default_repo_points_to_public_releases_repo() {
        assert_eq!(DEFAULT_REPO, "Aplex1234/Clip-It-Software");
        assert!(is_valid_github_repo(DEFAULT_REPO));
        assert!(!is_original_repo(DEFAULT_REPO));
    }

    #[test]
    fn test_valid_release_repos() {
        assert!(is_valid_github_repo("example/clip-it"));
        assert!(is_valid_github_repo("org_1/ClipIt.App"));
        assert!(!is_valid_github_repo(""));
        assert!(!is_valid_github_repo("no-slash"));
        assert!(!is_valid_github_repo("a/b/c"));
        assert!(!is_valid_github_repo("a/../b"));
    }

    #[test]
    fn test_feed_config_json_channel_and_blocking() {
        let wrong_channel = r#"{"channel":"other-app","repo":"example/clip-it"}"#;
        assert!(parse_feed_config_json(wrong_channel).is_err());

        let missing_channel = r#"{"repo":"example/clip-it"}"#;
        assert!(parse_feed_config_json(missing_channel).is_err());

        let blocked_orig = r#"{"channel":"clip-it","repo":"Bryson-he/laugh-clipper"}"#;
        assert_eq!(
            parse_feed_config_json(blocked_orig).unwrap(),
            UpdateFeedConfig::BlockedOriginalRepo {
                repo: "Bryson-he/laugh-clipper".to_string()
            }
        );

        let valid_repo = r#"{"channel":"clip-it","repo":"example/clip-it"}"#;
        assert_eq!(
            parse_feed_config_json(valid_repo).unwrap(),
            UpdateFeedConfig::GitHubReleases {
                repo: "example/clip-it".to_string(),
                required_signer_thumbprint: None,
            }
        );

        let insecure_http =
            r#"{"channel":"clip-it","feed_url":"http://example.com/manifest.json"}"#;
        assert!(parse_feed_config_json(insecure_http).is_err());

        let valid_https =
            r#"{"channel":"clip-it","feed_url":"https://updates.example.com/manifest.json"}"#;
        assert_eq!(
            parse_feed_config_json(valid_https).unwrap(),
            UpdateFeedConfig::ManifestUrl {
                url: "https://updates.example.com/manifest.json".to_string(),
                required_signer_thumbprint: None,
            }
        );
    }

    #[test]
    fn test_portable_marker_detection() {
        let dir = tempfile::tempdir().unwrap();
        assert!(portable_data_dir_for(dir.path()).is_none());

        fs::write(dir.path().join("portable.txt"), "portable").unwrap();
        assert_eq!(
            portable_data_dir_for(dir.path()),
            Some(dir.path().join("data"))
        );
        fs::remove_file(dir.path().join("portable.txt")).unwrap();

        fs::write(dir.path().join("portable"), "").unwrap();
        assert_eq!(
            portable_data_dir_for(dir.path()),
            Some(dir.path().join("data"))
        );
        fs::remove_file(dir.path().join("portable")).unwrap();

        fs::write(dir.path().join(".portable"), "").unwrap();
        assert_eq!(
            portable_data_dir_for(dir.path()),
            Some(dir.path().join("data"))
        );
    }
}
