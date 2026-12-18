use crate::auth::fernet::Fernet;
use crate::auth::ratelimit::RateLimiter;
use crate::config::Config;
use crate::scanner::Scanner;
use serde::Serialize;
use sqlx::SqlitePool;
use std::sync::Arc;

/// One entry of the in-memory import job table (Python `DOWNLOAD_JOBS` dict
/// in `routes/admin.py`). Serialized verbatim as the
/// `/api/admin/import-status/{job_id}` response: the album-only fields
/// (`total`/`current`/`current_title`/`downloaded`) are absent for
/// single-URL jobs, exactly like Python's per-job dicts (L1339 vs L1366).
#[derive(Debug, Clone, Serialize)]
pub struct DownloadJob {
    pub status: String,
    /// Python keeps `round(pct, 1)`; the initial value is `0` there and
    /// `0.0` here (the UI only interpolates it, so the difference is
    /// cosmetic).
    pub progress: f64,
    pub title: Option<String>,
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub downloaded: Option<u64>,
}

impl DownloadJob {
    /// Python single-URL job (L1339):
    /// `{"status": "queued", "progress": 0, "title": None, "error": None}`.
    pub fn single() -> Self {
        Self {
            status: "queued".to_string(),
            progress: 0.0,
            title: None,
            error: None,
            total: None,
            current: None,
            current_title: None,
            downloaded: None,
        }
    }

    /// Python album job (L1366-1369): same, plus the album progress fields.
    pub fn album(title: String) -> Self {
        Self {
            title: Some(title),
            total: Some(0),
            current: Some(0),
            current_title: Some(String::new()),
            downloaded: Some(0),
            ..Self::single()
        }
    }

    /// Python `_cleanup_old_jobs` keeps jobs whose status is `done`/`error`.
    pub fn finished(&self) -> bool {
        matches!(self.status.as_str(), "done" | "error")
    }
}

/// Job table: `Vec` (not `HashMap`) to preserve Python's dict insertion
/// order — `_cleanup_old_jobs` drops the *oldest* finished jobs and keeps
/// the 50 most recently created ones. Guarded by one mutex like Python's
/// `DOWNLOAD_LOCK`.
pub type DownloadJobs = Arc<tokio::sync::Mutex<Vec<(String, DownloadJob)>>>;

/// Phase 5: progress of the background lyrics scan.
///
/// `scan_all_lyrics` used to run inline in the request handler — with the
/// 300 ms LRCLIB throttle a 500-track library held the HTTP connection open
/// for minutes (and the browser/proxy eventually gave up). The work now runs
/// in a spawned task and the UI polls `GET /api/admin/lyrics/scan-status`.
#[derive(Debug, Clone, Default, Serialize)]
pub struct LyricsScanStatus {
    pub running: bool,
    /// `true` once a run has finished (including the empty-library fast path).
    pub done: bool,
    pub total: i64,
    pub scanned: i64,
    pub found: i64,
    pub errors: i64,
}

/// Shared server state passed to every handler via `State<AppState>`.
#[derive(Clone)]
pub struct AppState {
    pub pool: SqlitePool,
    pub config: Arc<Config>,
    pub rate: Arc<RateLimiter>,
    pub fernet: Arc<Fernet>,
    /// Caps concurrent ffmpeg transcodes (Python: asyncio.Semaphore(10)).
    pub transcode_sem: Arc<tokio::sync::Semaphore>,
    /// Scan status/lock + filesystem watcher handle (Python: scanner globals).
    pub scanner: Arc<Scanner>,
    /// Import jobs (Python: `DOWNLOAD_JOBS` + `DOWNLOAD_LOCK` in admin.py).
    pub download_jobs: DownloadJobs,
    /// Phase 5: background lyrics-scan progress (see [`LyricsScanStatus`]).
    pub lyrics_scan: Arc<tokio::sync::Mutex<LyricsScanStatus>>,
}

impl AppState {
    pub fn new(pool: SqlitePool, config: Arc<Config>, fernet: Arc<Fernet>) -> Self {
        Self {
            pool,
            config,
            rate: Arc::new(RateLimiter::new()),
            fernet,
            transcode_sem: Arc::new(tokio::sync::Semaphore::new(10)),
            scanner: Arc::new(Scanner::new()),
            download_jobs: Arc::new(tokio::sync::Mutex::new(Vec::new())),
            lyrics_scan: Arc::new(tokio::sync::Mutex::new(LyricsScanStatus::default())),
        }
    }
}
