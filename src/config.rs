use serde::Deserialize;
use std::path::{Path, PathBuf};

/// Runtime configuration.
///
/// Precedence (matches Python `config.py`):
///   environment variable  >  /etc/moidify/config.json  >  defaults
/// `max_upload_size` additionally honors the DB `settings` table (checked at runtime).
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Interface the server binds to (Phase 5; `0.0.0.0` by default).
    pub bind: String,
    pub port: u16,
    pub music_dir: PathBuf,
    pub covers_dir: PathBuf,
    pub db_path: PathBuf,
    pub max_upload_size: i64,
    pub lastfm_api_key: String,
    pub lastfm_api_secret: String,
}

impl Default for Config {
    fn default() -> Self {
        let base = base_dir();
        Self {
            bind: "0.0.0.0".to_string(),
            port: 8000,
            music_dir: base.join("music"),
            covers_dir: base.join("covers"),
            db_path: base.join("data").join("music.db"),
            max_upload_size: (2.5_f64 * 1024_f64.powi(3)) as i64, // 2.5 GiB
            lastfm_api_key: String::new(),
            lastfm_api_secret: String::new(),
        }
    }
}

#[derive(Debug, Default, Deserialize)]
struct FileConfig {
    bind: Option<String>,
    port: Option<u16>,
    music_dir: Option<PathBuf>,
    covers_dir: Option<PathBuf>,
    db_path: Option<PathBuf>,
    max_upload_size: Option<i64>,
    lastfm_api_key: Option<String>,
    lastfm_api_secret: Option<String>,
}

/// Install root: `config.json`, `version.txt`, `static/`, and the default
/// `music/`/`covers/`/`data/` directories.
///
/// Phase 5: resolved at **runtime** instead of the compile-time
/// `env!("CARGO_MANIFEST_DIR")`, which baked the build machine's source
/// tree into the executable — a release binary only worked while that exact
/// source directory still existed at the same path.
///
/// Order: `MOIDIFY_BASE_DIR` → the executable's own directory → the current
/// working directory → the build-time source tree as a last resort. A
/// directory only qualifies if it actually looks like an install (contains
/// `static/`, `version.txt`, or `config.json`), which keeps `cargo run` and
/// the test suite resolving to the repo root as before.
pub fn base_dir() -> PathBuf {
    if let Ok(v) = std::env::var("MOIDIFY_BASE_DIR") {
        let v = v.trim();
        if !v.is_empty() {
            return PathBuf::from(v);
        }
    }

    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.to_path_buf());
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd);
    }
    for candidate in candidates {
        if looks_like_base(&candidate) {
            return candidate;
        }
    }

    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn looks_like_base(dir: &Path) -> bool {
    dir.join("static").is_dir()
        || dir.join("version.txt").is_file()
        || dir.join("config.json").is_file()
}

impl Config {
    /// Load config.json (if present) then apply env overrides.
    pub fn load() -> Self {
        let mut cfg = Self::default();

        let installed = Path::new("/etc/moidify/config.json");
        let path = if installed.exists() {
            installed.to_path_buf()
        } else {
            base_dir().join("config.json")
        };

        if let Ok(raw) = std::fs::read_to_string(&path) {
            match serde_json::from_str::<FileConfig>(&raw) {
                Ok(fc) => {
                    if let Some(v) = fc.bind {
                        cfg.bind = v;
                    }
                    if let Some(v) = fc.port {
                        cfg.port = v;
                    }
                    if let Some(v) = fc.music_dir {
                        cfg.music_dir = v;
                    }
                    if let Some(v) = fc.covers_dir {
                        cfg.covers_dir = v;
                    }
                    if let Some(v) = fc.db_path {
                        cfg.db_path = v;
                    }
                    if let Some(v) = fc.max_upload_size {
                        cfg.max_upload_size = v;
                    }
                    if let Some(v) = fc.lastfm_api_key {
                        cfg.lastfm_api_key = v;
                    }
                    if let Some(v) = fc.lastfm_api_secret {
                        cfg.lastfm_api_secret = v;
                    }
                }
                Err(e) => {
                    tracing::warn!(path = %path.display(), error = %e, "failed to parse config.json")
                }
            }
        }

        // Env always wins (matches Python behavior).
        if let Ok(v) = std::env::var("MOIDIFY_BIND") {
            if !v.trim().is_empty() {
                cfg.bind = v.trim().to_string();
            }
        }
        if let Ok(v) = std::env::var("MOIDIFY_PORT") {
            if let Ok(n) = v.parse() {
                cfg.port = n;
            }
        }
        if let Ok(v) = std::env::var("MOIDIFY_MUSIC_DIR") {
            cfg.music_dir = PathBuf::from(v);
        }
        if let Ok(v) = std::env::var("MOIDIFY_COVERS_DIR") {
            cfg.covers_dir = PathBuf::from(v);
        }
        if let Ok(v) = std::env::var("MOIDIFY_DB_PATH") {
            cfg.db_path = PathBuf::from(v);
        }
        if let Ok(v) = std::env::var("MOIDIFY_MAX_UPLOAD_SIZE") {
            if let Ok(n) = v.parse() {
                cfg.max_upload_size = n;
            }
        }
        if let Ok(v) = std::env::var("MOIDIFY_LASTFM_KEY") {
            cfg.lastfm_api_key = v;
        }
        if let Ok(v) = std::env::var("MOIDIFY_LASTFM_SECRET") {
            cfg.lastfm_api_secret = v;
        }

        cfg
    }

    /// Create the directories the server needs (mirrors Python `config.py` side effects).
    pub fn ensure_dirs(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.music_dir)?;
        std::fs::create_dir_all(&self.covers_dir)?;
        if let Some(parent) = self.db_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        Ok(())
    }

    /// App version from `version.txt` (fallback "3.0.0").
    ///
    /// Phase 5: `version.txt` is the single source of truth for the value
    /// exposed by `/api/version`; the `version_txt_matches_cargo` test keeps
    /// it from drifting away from `Cargo.toml` again (it said `2.0` while
    /// the crate said `3.0.0`).
    pub fn version() -> String {
        let path = base_dir().join("version.txt");
        std::fs::read_to_string(path)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "3.0.0".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_txt_matches_cargo() {
        assert_eq!(
            Config::version(),
            env!("CARGO_PKG_VERSION"),
            "version.txt and Cargo.toml have drifted — bump both together"
        );
    }

    #[test]
    fn base_dir_resolves_to_a_real_install_root() {
        // Under `cargo test` the working directory is the package root, so
        // the runtime probe must land on the repo (which has `static/`)
        // rather than `target/debug/deps`.
        let base = base_dir();
        assert!(
            base.join("static").is_dir() || base.join("version.txt").is_file(),
            "resolved base dir {base:?} does not look like an install"
        );
    }
}
