//! Import endpoints: `import-url`, `import-album`, `import-status` and
//! `search-album` — port of Python `routes/admin.py` L1330-1410 plus the
//! `DOWNLOAD_JOBS` machinery (L25-463).
//!
//! Python runs the workers on daemon threads with `yt_dlp` as a library;
//! here they are tokio tasks that shell out to the `yt-dlp` binary (the
//! same tool the Python package wraps), parse its progress lines, and
//! write tags with lofty instead of mutagen.

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use axum::extract::{Path as PathParam, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::auth::extractors::AdminUser;
use crate::error::{AppError, AppResult};
use crate::state::{AppState, DownloadJob};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/admin/import-url", post(import_url))
        .route("/api/admin/import-status/{job_id}", get(import_status))
        .route("/api/admin/import-album", post(import_album))
        .route("/api/admin/search-album", get(search_album))
}

// ── Format table (Python `_FORMAT_OPTIONS`, L43-51) ──────────────────────────

struct FmtCfg {
    codec: &'static str,
    quality: &'static str,
    ext: &'static str,
    is_video: bool,
}

const FORMATS: &[(&str, FmtCfg)] = &[
    (
        "mp3",
        FmtCfg {
            codec: "mp3",
            quality: "192",
            ext: "mp3",
            is_video: false,
        },
    ),
    (
        "flac",
        FmtCfg {
            codec: "flac",
            quality: "0",
            ext: "flac",
            is_video: false,
        },
    ),
    (
        "opus",
        FmtCfg {
            codec: "opus",
            quality: "128",
            ext: "opus",
            is_video: false,
        },
    ),
    (
        "aac",
        FmtCfg {
            codec: "aac",
            quality: "192",
            ext: "m4a",
            is_video: false,
        },
    ),
    (
        "wav",
        FmtCfg {
            codec: "wav",
            quality: "0",
            ext: "wav",
            is_video: false,
        },
    ),
    (
        "mp4",
        FmtCfg {
            codec: "mp4",
            quality: "best",
            ext: "mp4",
            is_video: true,
        },
    ),
    (
        "mkv",
        FmtCfg {
            codec: "mkv",
            quality: "best",
            ext: "mkv",
            is_video: true,
        },
    ),
];

fn fmt_cfg(fmt: &str) -> Option<&'static FmtCfg> {
    FORMATS.iter().find(|(k, _)| *k == fmt).map(|(_, v)| v)
}

// ── URL validation (Python `_validate_import_url`, L54-59) ───────────────────

/// urlparse parity without pulling in the `url` crate: scheme = `[A-Za-z]
/// [A-Za-z0-9+.-]*` before the first `:` (urlparse lowercases it and rejects
/// a leading digit, so `example.com:8080/x` really does parse as scheme
/// `example.com`), netloc = authority up to the first `/`, `?` or `#` —
/// and only when it follows `//` (otherwise urlparse leaves netloc empty).
fn validate_import_url(url: &str) -> AppResult<()> {
    let scheme_end = url.find(':').filter(|i| {
        let mut cs = url[..*i].chars();
        cs.next().is_some_and(|c| c.is_ascii_alphabetic())
            && cs.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    });
    let (scheme, rest) = match scheme_end {
        Some(i) => (url[..i].to_ascii_lowercase(), &url[i + 1..]),
        // No (valid) scheme — urlparse reports `scheme == ""` for these too.
        None => (String::new(), url),
    };
    if scheme != "http" && scheme != "https" {
        return Err(AppError::BadRequest(format!(
            "URL scheme '{scheme}' not allowed. Only http/https URLs are supported."
        )));
    }
    let after = rest.strip_prefix("//").unwrap_or("");
    let netloc = after.split(['/', '?', '#']).next().unwrap_or("");
    if netloc.is_empty() {
        return Err(AppError::BadRequest("Invalid URL: no hostname".into()));
    }
    Ok(())
}

// ── Job table (Python `DOWNLOAD_JOBS` + `DOWNLOAD_LOCK`) ─────────────────────

const MAX_DOWNLOAD_JOBS: usize = 100;

/// Python `_cleanup_old_jobs` (L30-35): keep the 50 most recently *created*
/// finished jobs, drop the rest.
fn cleanup_old_jobs(jobs: &mut Vec<(String, DownloadJob)>) {
    let done = jobs.iter().filter(|(_, j)| j.finished()).count();
    let mut to_drop = done.saturating_sub(50);
    let mut i = 0;
    while i < jobs.len() && to_drop > 0 {
        if jobs[i].1.finished() {
            jobs.remove(i);
            to_drop -= 1;
        } else {
            i += 1;
        }
    }
}

/// Python L1334-1338: cleanup + cap check + insert under one lock.
async fn enqueue_job(app: &AppState, id: String, job: DownloadJob) -> AppResult<()> {
    let mut jobs = app.download_jobs.lock().await;
    cleanup_old_jobs(&mut jobs);
    if jobs.len() >= MAX_DOWNLOAD_JOBS {
        return Err(AppError::ServiceUnavailable(
            "Too many download jobs. Wait for some to complete.".into(),
        ));
    }
    jobs.push((id, job));
    Ok(())
}

/// Apply a mutation to a job (Python's `with DOWNLOAD_LOCK:` blocks).
async fn with_job<F: FnOnce(&mut DownloadJob)>(app: &AppState, id: &str, f: F) {
    let mut jobs = app.download_jobs.lock().await;
    if let Some((_, job)) = jobs.iter_mut().find(|(jid, _)| jid == id) {
        f(job);
    }
}

/// Python `uuid.uuid4().hex[:12]`.
fn new_job_id() -> String {
    format!("{:016x}", rand::random::<u64>())[..12].to_string()
}

// ── Endpoints ────────────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct ImportUrlBody {
    url: String,
    #[serde(default = "default_format")]
    format: String,
}

fn default_format() -> String {
    "mp3".to_string()
}

/// Python `POST /api/admin/import-url` (L1330-1341).
async fn import_url(
    State(app): State<AppState>,
    AdminUser(_user): AdminUser,
    Json(body): Json<ImportUrlBody>,
) -> AppResult<Json<Value>> {
    validate_import_url(&body.url)?;
    let job_id = new_job_id();
    enqueue_job(&app, job_id.clone(), DownloadJob::single()).await?;
    tokio::spawn(download_worker(
        app.clone(),
        job_id.clone(),
        body.url,
        body.format,
    ));
    Ok(Json(json!({ "job_id": job_id, "status": "queued" })))
}

/// Python `GET /api/admin/import-status/{job_id}` (L1344-1351).
async fn import_status(
    State(app): State<AppState>,
    AdminUser(_user): AdminUser,
    PathParam(job_id): PathParam<String>,
) -> AppResult<Json<DownloadJob>> {
    let jobs = app.download_jobs.lock().await;
    let job = jobs
        .iter()
        .find(|(id, _)| *id == job_id)
        .map(|(_, j)| j.clone())
        .ok_or_else(|| AppError::NotFound("Job not found".into()))?;
    Ok(Json(job))
}

#[derive(Deserialize)]
struct ImportAlbumBody {
    url: String,
    artist: String,
    album: String,
    #[serde(default = "default_format")]
    format: String,
}

/// Python `POST /api/admin/import-album` (L1354-1375).
async fn import_album(
    State(app): State<AppState>,
    AdminUser(_user): AdminUser,
    Json(body): Json<ImportAlbumBody>,
) -> AppResult<Json<Value>> {
    if !body.url.is_empty() {
        validate_import_url(&body.url)?;
    }
    if body.artist.trim().is_empty() || body.album.trim().is_empty() {
        return Err(AppError::BadRequest(
            "Artist and album name are required".into(),
        ));
    }
    let title = format!("{} - {}", body.artist, body.album);
    let job_id = new_job_id();
    enqueue_job(&app, job_id.clone(), DownloadJob::album(title)).await?;
    tokio::spawn(album_download_worker(
        app.clone(),
        job_id.clone(),
        body.url,
        body.artist,
        body.album,
        body.format,
    ));
    Ok(Json(json!({ "job_id": job_id, "status": "queued" })))
}

#[derive(Deserialize)]
struct SearchQuery {
    q: String,
}

/// Python `GET /api/admin/search-album` (L1378-1406). No frontend caller —
/// ported for API parity with the Python backend.
async fn search_album(
    State(_app): State<AppState>,
    AdminUser(_user): AdminUser,
    Query(q): Query<SearchQuery>,
) -> AppResult<Json<Value>> {
    // Python L1384 uses the short message here (workers use the long one).
    if !which("yt-dlp") {
        return Err(AppError::ServiceUnavailable(
            "yt-dlp is not installed".into(),
        ));
    }
    let target = format!("ytsearch10:{}", q.q);
    let info = ytdlp_json(&target, &["--flat-playlist"])
        .await
        .map_err(|e| AppError::Internal(anyhow::anyhow!("Search failed: {e}")))?;
    let entries: Vec<Value> = info
        .get("entries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let out: Vec<Value> = entries
        .iter()
        // Python `if not e: continue` — null *and* empty dict are falsy.
        .filter(|e| !e.is_null() && !e.as_object().is_some_and(|o| o.is_empty()))
        .map(|e| {
            // Python: `e.get('webpage_url') or e.get('url', '')` — `or`
            // semantics fall through on null/empty, the rest are `.get(k, d)`.
            let url = match e.get("webpage_url") {
                Some(Value::String(s)) if !s.is_empty() => json!(s),
                _ => e.get("url").cloned().unwrap_or_else(|| json!("")),
            };
            json!({
                "url": url,
                "title": e.get("title").cloned().unwrap_or_else(|| json!("")),
                "duration": e.get("duration").cloned().unwrap_or_else(|| json!(0)),
                "thumbnail": e.get("thumbnail").cloned().unwrap_or_else(|| json!("")),
                "uploader": e.get("uploader").cloned().unwrap_or_else(|| json!("")),
                "view_count": e.get("view_count").cloned().unwrap_or_else(|| json!(0)),
            })
        })
        .collect();
    Ok(Json(Value::Array(out)))
}

// ── yt-dlp process helpers ───────────────────────────────────────────────────

/// `shutil.which` parity (PATH scan; Windows also tries `.exe`/`.cmd`/`.bat`).
fn which(bin: &str) -> bool {
    let Some(paths) = std::env::var_os("PATH") else {
        return false;
    };
    let exts: &[&str] = if cfg!(windows) {
        &["", ".exe", ".cmd", ".bat"]
    } else {
        &[""]
    };
    std::env::split_paths(&paths).any(|dir| {
        exts.iter()
            .any(|ext| dir.join(format!("{bin}{ext}")).is_file())
    })
}

/// Python raises when `import yt_dlp` fails (L231-238). The Rust port ships
/// as a native binary, so the install hints name the binary installers.
fn ensure_yt_dlp() -> AppResult<()> {
    if which("yt-dlp") {
        return Ok(());
    }
    Err(AppError::ServiceUnavailable(
        "yt-dlp is not installed or not on PATH. Install it and restart the server:\n  \
         winget install yt-dlp.yt-dlp   (Windows)\n  \
         python3 -m pip install yt-dlp   (Linux/macOS)"
            .into(),
    ))
}

fn ensure_ffmpeg() -> anyhow::Result<()> {
    if which("ffmpeg") {
        return Ok(());
    }
    anyhow::bail!(
        "ffmpeg is required for audio downloads. Install it and restart the server:\n  \
         winget install Gyan.FFmpeg   (Windows)\n  \
         sudo apt install ffmpeg   (Debian/Ubuntu)"
    )
}

/// `yt-dlp` launcher: stdin closed, no console window on Windows.
fn ytdlp_command() -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new("yt-dlp");
    cmd.stdin(Stdio::null());
    #[cfg(windows)]
    {
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW (tokio inherent fn)
    }
    cmd
}

/// yt-dlp failure text: its own `ERROR:` line when present (what the Python
/// `DownloadError` would carry), else the last stderr line, else the code.
fn yt_error_message(stderr: &str, code: Option<i32>) -> String {
    if let Some(line) = stderr.lines().find(|l| l.starts_with("ERROR:")) {
        return line.trim().to_string();
    }
    if let Some(line) = stderr.lines().rev().find(|l| !l.trim().is_empty()) {
        return line.trim().to_string();
    }
    match code {
        Some(c) => format!("yt-dlp failed with exit code {c}"),
        None => "yt-dlp failed".to_string(),
    }
}

/// Extract-only run: `yt-dlp -J` (help: "Simulate unless --no-simulate is
/// used", so no download happens). Python gets the same info dict from its
/// single `extract_info(download=True)` call; the CLI needs a separate call.
async fn ytdlp_json(url: &str, extra: &[&str]) -> anyhow::Result<Value> {
    let output = ytdlp_command()
        .args(["-J", "--no-warnings"])
        .args(extra)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .await?;
    if !output.status.success() {
        anyhow::bail!(yt_error_message(
            &String::from_utf8_lossy(&output.stderr),
            output.status.code()
        ));
    }
    Ok(serde_json::from_slice(&output.stdout)?)
}

/// Download run with progress parsing (`--newline` makes every progress
/// update its own line; Python reads the same numbers via progress hooks).
async fn ytdlp_download(app: &AppState, job_id: &str, args: &[&str]) -> anyhow::Result<()> {
    use tokio::io::AsyncBufReadExt;

    let mut child = ytdlp_command()
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    // Drain stderr concurrently — a full pipe would deadlock the child.
    let stderr = child.stderr.take().expect("stderr piped");
    let stderr_task = tokio::spawn(async move {
        use tokio::io::AsyncReadExt;
        let mut buf = Vec::new();
        let mut stderr = stderr;
        let _ = stderr.read_to_end(&mut buf).await;
        String::from_utf8_lossy(&buf).into_owned()
    });

    let stdout = child.stdout.take().expect("stdout piped");
    let mut lines = tokio::io::BufReader::new(stdout).lines();
    while let Some(line) = lines.next_line().await? {
        if let Some(pct) = parse_progress(&line) {
            with_job(app, job_id, |j| j.progress = pct).await;
        }
    }

    let status = child.wait().await?;
    let stderr = stderr_task.await.unwrap_or_default();
    if !status.success() {
        anyhow::bail!(yt_error_message(&stderr, status.code()));
    }
    Ok(())
}

/// `[download]  45.2% of 10.00MiB at 2.00MiB/s ETA 00:05` → `45.2`
/// (Python hook: `round(pct, 1)`).
fn parse_progress(line: &str) -> Option<f64> {
    let rest = line.split("[download]").nth(1)?;
    let pct = rest.trim_start().split('%').next()?.trim();
    let pct: f64 = pct.parse().ok()?;
    Some((pct * 10.0).round() / 10.0)
}

// ── Workers (Python `_download_worker` L228-326 / `_album_download_worker`
//    L339-462, on tokio tasks instead of daemon threads) ─────────────────────

/// Python `_download_worker`: on failure the single-file import deletes the
/// downloaded file (`outfile.unlink()`), album imports keep partial results.
async fn download_worker(app: AppState, job_id: String, url: String, fmt: String) {
    let mut outfile: Option<PathBuf> = None;
    match run_single_import(&app, &job_id, &url, &fmt, &mut outfile).await {
        Ok(()) => {
            with_job(&app, &job_id, |j| j.status = "done".to_string()).await;
        }
        Err(e) => {
            if let Some(path) = &outfile {
                let _ = tokio::fs::remove_file(path).await;
            }
            with_job(&app, &job_id, |j| {
                j.status = "error".to_string();
                j.error = Some(e.to_string());
            })
            .await;
        }
    }
}

async fn run_single_import(
    app: &AppState,
    job_id: &str,
    url: &str,
    fmt: &str,
    outfile: &mut Option<PathBuf>,
) -> anyhow::Result<()> {
    // Python check order (L231-253): yt-dlp → ffmpeg → format.
    ensure_yt_dlp().map_err(|e| anyhow::anyhow!("{e}"))?;
    ensure_ffmpeg()?;
    let cfg = fmt_cfg(fmt).ok_or_else(|| anyhow::anyhow!("Unsupported format: {fmt}"))?;

    with_job(app, job_id, |j| j.status = "downloading".to_string()).await;

    // Step 1 — metadata (Python's `extract_info` returns info + downloads;
    // the CLI splits that into `-J` and a download run).
    let info = ytdlp_json(url, &[]).await?;
    let video_id = info.get("id").and_then(Value::as_str).unwrap_or("");
    if video_id.is_empty() {
        anyhow::bail!("Could not determine video ID from response");
    }

    let title = first_str(&info, &["title"]).unwrap_or_else(|| "Unknown".to_string());
    let artist = first_str(&info, &["uploader", "channel", "artist"])
        .unwrap_or_else(|| "Unknown".to_string());
    let album = first_str(&info, &["album"]).unwrap_or_default();
    let year = first_str(&info, &["release_year", "year"]).unwrap_or_default();
    let genre = first_str(&info, &["genre"]).unwrap_or_default();
    let track_num = first_str(&info, &["track_number", "playlist_index"]).unwrap_or_default();
    let thumbnail = first_str(&info, &["thumbnail"]).unwrap_or_default();

    // Step 2 — download (Python ydl_opts L256-268).
    let outtmpl = app
        .config
        .music_dir
        .join("%(id)s.%(ext)s")
        .to_string_lossy()
        .to_string();
    let mut args: Vec<String> = vec![
        "--newline".into(),
        "--no-warnings".into(),
        "--format".into(),
        if cfg.is_video {
            "bestvideo[ext=mp4]+bestaudio[ext=m4a]/bestvideo+bestaudio/best".into()
        } else {
            "bestaudio/best".into()
        },
        "--output".into(),
        outtmpl,
        "--max-filesize".into(),
        "500000000".into(),
    ];
    if !cfg.is_video {
        args.extend([
            "--extract-audio".to_string(),
            "--audio-format".to_string(),
            cfg.codec.to_string(),
            "--audio-quality".to_string(),
            cfg.quality.to_string(),
        ]);
    }
    args.push(url.to_string());
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    ytdlp_download(app, job_id, &arg_refs).await?;

    // Locate the file (Python L286-297): `{id}.{ext}` first, then a scan —
    // video accepts any extension (yt-dlp may merge to a different one).
    let music_dir = &app.config.music_dir;
    let expected = music_dir.join(format!("{video_id}.{}", cfg.ext));
    let path = if expected.exists() {
        expected
    } else {
        find_downloaded(music_dir, video_id, cfg).await?
    };
    *outfile = Some(path.clone());

    // Tags only for the formats Python's `_write_tags` actually handles —
    // mp3/flac/opus/aac branches exist, wav has none (L226) and video
    // formats are skipped at L299. Lyrics/cover are fetched inside those
    // branches too, so the gate also avoids Python's wasted caption fetch.
    if matches!(fmt, "mp3" | "flac" | "opus" | "aac") {
        let lyrics = fetch_yt_lyrics(&info).await;
        let cover = fetch_cover(&thumbnail).await;
        write_tags(
            &path,
            TagInput {
                title: title.clone(),
                artist: artist.clone(),
                album,
                year,
                genre,
                track_num,
                cover,
                lyrics,
            },
        )
        .await?;
    }

    with_job(app, job_id, |j| {
        j.title = Some(format!("{title} \u{2014} {artist}")); // Python f"{title} — {artist}"
        j.status = "importing".to_string();
    })
    .await;

    if let Err(msg) = crate::scanner::process_file(app, &path, false).await {
        let mut st = app.scanner.status.lock().await;
        crate::scanner::push_error(&mut st, msg);
    }
    Ok(())
}

/// Python's directory scan for `{video_id}` (L287-295).
async fn find_downloaded(
    music_dir: &std::path::Path,
    video_id: &str,
    cfg: &FmtCfg,
) -> anyhow::Result<PathBuf> {
    let mut dir = tokio::fs::read_dir(music_dir).await?;
    while let Some(entry) = dir.next_entry().await? {
        let path = entry.path();
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let hit = if cfg.is_video {
            stem == video_id
        } else {
            stem == video_id && ext == cfg.ext
        };
        if hit {
            return Ok(path);
        }
    }
    anyhow::bail!("Downloaded file not found for video ID {video_id}")
}

/// Python `_album_download_worker` (L339-462).
async fn album_download_worker(
    app: AppState,
    job_id: String,
    url: String,
    artist: String,
    album: String,
    fmt: String,
) {
    match run_album_import(&app, &job_id, &url, &artist, &album, &fmt).await {
        Ok(count) => {
            with_job(&app, &job_id, |j| {
                j.status = "done".to_string();
                j.downloaded = Some(count);
            })
            .await;
        }
        Err(e) => {
            with_job(&app, &job_id, |j| {
                j.status = "error".to_string();
                j.error = Some(e.to_string());
            })
            .await;
        }
    }
}

async fn run_album_import(
    app: &AppState,
    job_id: &str,
    url: &str,
    artist: &str,
    album: &str,
    fmt: &str,
) -> anyhow::Result<u64> {
    ensure_yt_dlp().map_err(|e| anyhow::anyhow!("{e}"))?;
    ensure_ffmpeg()?;
    let cfg = fmt_cfg(fmt).ok_or_else(|| anyhow::anyhow!("Unsupported format: {fmt}"))?;

    let album_dir =
        app.config
            .music_dir
            .join(format!("{} - {}", sanitize(artist), sanitize(album)));
    tokio::fs::create_dir_all(&album_dir).await?; // Python mkdir(parents, exist_ok)

    with_job(app, job_id, |j| {
        j.status = "extracting".to_string();
        j.total = Some(0);
        j.current = Some(0);
        j.current_title = Some(String::new());
    })
    .await;

    // Extract the track list without downloading (Python info_opts L374-381).
    let info = ytdlp_json(url, &[]).await?;
    let entries: Vec<Value> = match &info {
        Value::Object(map) => match map.get("entries") {
            // Python `info.get('entries', [info])` — key absent → [info];
            // key present but null/non-list → falsy → "No tracks found…".
            None => vec![info.clone()],
            Some(Value::Array(a)) => a.clone(),
            Some(_) => Vec::new(),
        },
        // Python: `if isinstance(info, dict) else []`.
        _ => Vec::new(),
    };
    if entries.is_empty() {
        anyhow::bail!("No tracks found in the provided URL");
    }

    with_job(app, job_id, |j| {
        j.total = Some(entries.len() as u64);
        j.status = "downloading".to_string();
    })
    .await;

    let mut downloaded: u64 = 0;
    for (i, entry) in entries.iter().enumerate() {
        // Python `if not entry: continue` — null/{} skip (non-objects are
        // skipped too rather than crashing like Python's `.get` would).
        let Value::Object(e) = entry else {
            continue;
        };
        if e.is_empty() {
            continue;
        }
        let webpage_url = e.get("webpage_url").and_then(Value::as_str).unwrap_or("");
        let track_id = e.get("id").and_then(Value::as_str).unwrap_or("");
        if webpage_url.is_empty() && track_id.is_empty() {
            continue;
        }
        let track_url = if webpage_url.is_empty() {
            format!("https://www.youtube.com/watch?v={track_id}")
        } else {
            webpage_url.to_string()
        };

        // Python `entry.get('playlist_index', i+1) or (i+1)` — null/0 → i+1.
        let track_num = e
            .get("playlist_index")
            .and_then(Value::as_i64)
            .filter(|n| *n > 0)
            .unwrap_or((i + 1) as i64);

        // `entry.get('track') or entry.get('title', '') or f'Track {n}'`
        let track_title =
            first_str(entry, &["track", "title"]).unwrap_or_else(|| format!("Track {track_num}"));
        let track_artist = first_str(entry, &["artist", "uploader", "channel"])
            .unwrap_or_else(|| artist.to_string());
        let track_album = first_str(entry, &["album"]).unwrap_or_else(|| album.to_string());
        let track_year = first_str(entry, &["release_year", "year"]).unwrap_or_default();
        let thumbnail = first_str(entry, &["thumbnail"]).unwrap_or_default();

        with_job(app, job_id, |j| {
            j.current = Some(i as u64 + 1);
            j.current_title = Some(track_title.clone());
        })
        .await;

        let safe_title = sanitize(&track_title);
        let output_tmpl = album_dir
            .join(format!("{track_num:02} - {safe_title}.%(ext)s"))
            .to_string_lossy()
            .to_string();

        // One track: download → locate → tag → import. Python wraps all of
        // this in try/except per track (L429-454): failures log + continue.
        match download_one_track(
            app,
            job_id,
            cfg,
            &album_dir,
            &output_tmpl,
            &AlbumTrack {
                url: &track_url,
                track_id,
                title: &track_title,
                artist: &track_artist,
                album: &track_album,
                year: &track_year,
                thumbnail: &thumbnail,
                track_num,
                entry,
            },
        )
        .await
        {
            Err(e) => {
                tracing::warn!("Failed to download track {} ({}): {e}", i + 1, track_title);
                continue;
            }
            Ok(false) => continue, // expected file missing → Python skips silently
            Ok(true) => downloaded += 1,
        }
    }

    // Python sets `done`/`downloaded` in the worker after this returns (L456).
    Ok(downloaded)
}

/// Everything one album track needs (Python L395-447 reads these off the
/// playlist entry / per-track info dict).
struct AlbumTrack<'a> {
    url: &'a str,
    track_id: &'a str,
    title: &'a str,
    artist: &'a str,
    album: &'a str,
    year: &'a str,
    thumbnail: &'a str,
    track_num: i64,
    /// Playlist entry — full (non-flat) extraction already put the caption
    /// URLs / description here, which Python reads off the per-track
    /// `extract_info` return value instead.
    entry: &'a Value,
}

/// One album track (Python L416-454). `Ok(false)` = expected file missing
/// (silent skip), `Err` = yt-dlp/other failure (logged by the caller).
async fn download_one_track(
    app: &AppState,
    job_id: &str,
    cfg: &FmtCfg,
    album_dir: &std::path::Path,
    output_tmpl: &str,
    t: &AlbumTrack<'_>,
) -> anyhow::Result<bool> {
    let args = [
        "--newline",
        "--no-warnings",
        "--format",
        "bestaudio/best",
        "--output",
        output_tmpl,
        "--max-filesize",
        "500000000",
        "--extract-audio",
        "--audio-format",
        cfg.codec,
        "--audio-quality",
        cfg.quality,
        t.url,
    ];
    ytdlp_download(app, job_id, &args).await?;

    // Locate the result (Python L434-443): `{NN} - {title}.{ext}` first,
    // then a loose stem match (`endswith(title)` or the video id).
    let mut found: Option<PathBuf> = None;
    let prefix = format!("{:02} - ", t.track_num);
    let mut dir = tokio::fs::read_dir(album_dir).await?;
    while let Some(entry) = dir.next_entry().await? {
        let path = entry.path();
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if stem.starts_with(&prefix) && ext == cfg.ext {
            found = Some(path);
            break;
        }
    }
    if found.is_none() {
        let safe_title = sanitize(t.title);
        let mut dir = tokio::fs::read_dir(album_dir).await?;
        while let Some(entry) = dir.next_entry().await? {
            let path = entry.path();
            let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
            if stem.ends_with(&safe_title) || stem.contains(t.track_id) {
                found = Some(path);
                break;
            }
        }
    }
    let Some(path) = found else {
        return Ok(false);
    };

    // Tags only for the formats Python's `_write_tags` actually handles
    // (mp3/flac/opus/aac — wav has no branch, video formats are excluded in
    // the single-URL worker and fall through in the album worker).
    if matches!(cfg.codec, "mp3" | "flac" | "opus" | "aac") {
        let lyrics = fetch_yt_lyrics(t.entry).await;
        let cover = fetch_cover(t.thumbnail).await;
        write_tags(
            &path,
            TagInput {
                title: t.title.to_string(),
                artist: t.artist.to_string(),
                album: t.album.to_string(),
                year: t.year.to_string(),
                genre: String::new(), // Python album worker passes "" (L447)
                track_num: t.track_num.to_string(),
                cover,
                lyrics,
            },
        )
        .await?;
    }

    with_job(app, job_id, |j| j.status = "importing".to_string()).await;
    if let Err(msg) = crate::scanner::process_file(app, &path, false).await {
        let mut st = app.scanner.status.lock().await;
        crate::scanner::push_error(&mut st, msg);
    }
    Ok(true)
}

// ── Metadata helpers ─────────────────────────────────────────────────────────

/// Python `info.get(k1) or info.get(k2) or …` + `str(...)`: the first key
/// holding a non-empty string or non-zero number (stringified); null, `""`,
/// `0` and missing keys fall through to the next one.
fn first_str(v: &Value, keys: &[&str]) -> Option<String> {
    for k in keys {
        match v.get(k) {
            Some(Value::String(s)) if !s.is_empty() => return Some(s.clone()),
            Some(Value::Number(n)) if n.as_f64() != Some(0.0) => return Some(n.to_string()),
            _ => {}
        }
    }
    None
}

/// Python `_sanitize` (L329-336): drop `<>:"/\|?*`, trim, `"Unknown"` when
/// empty, truncate to 200 chars.
fn sanitize(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .filter(|c| !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'))
        .collect();
    let trimmed = cleaned.trim();
    let out = if trimmed.is_empty() {
        "Unknown"
    } else {
        trimmed
    };
    out.chars().take(200).collect()
}

/// GET `url` as text (Python's `urllib` with a browser UA, 15 s timeout).
async fn fetch_text(url: &str) -> Option<String> {
    let client = reqwest::Client::builder().build().ok()?;
    let resp = client
        .get(url)
        .header(reqwest::header::USER_AGENT, "Mozilla/5.0")
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .ok()?;
    resp.text().await.ok()
}

/// Python `_fetch_cover` (L62-77): fetch artwork, guess the mime from the
/// content type (png / webp / default jpeg).
async fn fetch_cover(url: &str) -> Option<(String, Vec<u8>)> {
    if url.is_empty() {
        return None;
    }
    let client = reqwest::Client::builder().build().ok()?;
    let resp = client
        .get(url)
        .header(reqwest::header::USER_AGENT, "Mozilla/5.0")
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .ok()?;
    let ct = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let data = resp.bytes().await.ok()?.to_vec();
    let mime = if ct.contains("png") {
        "image/png"
    } else if ct.contains("webp") {
        "image/webp"
    } else {
        "image/jpeg"
    };
    Some((mime.to_string(), data))
}

/// Python `_caption_to_text` (L79-116): json3 concatenates segment text;
/// VTT/SRT drop headers, cue lines and indices, then strip `<…>` tags and
/// unescape the four HTML entities.
fn caption_to_text(data: &str, fmt: &str) -> String {
    if fmt == "json3" {
        let Ok(v) = serde_json::from_str::<Value>(data) else {
            return String::new();
        };
        let mut lines = Vec::new();
        if let Some(events) = v.get("events").and_then(Value::as_array) {
            for ev in events {
                if let Some(segs) = ev.get("segs").and_then(Value::as_array) {
                    for seg in segs {
                        if let Some(t) = seg.get("utf8").and_then(Value::as_str) {
                            let t = t.trim();
                            if !t.is_empty() {
                                lines.push(t.to_string());
                            }
                        }
                    }
                }
            }
        }
        return lines.join("\n");
    }

    use std::sync::LazyLock;
    static INDEX: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"^\d+$").unwrap());
    static TIMESTAMP: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"^\d{2}:\d{2}:\d{2}").unwrap());
    static TAG: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"<[^>]+>").unwrap());

    let mut lines = Vec::new();
    for line in data.split('\n') {
        let s = line.trim();
        if s.is_empty() {
            continue;
        }
        if s.starts_with("WEBVTT") || s.starts_with("Kind:") || s.starts_with("Language:") {
            continue;
        }
        if s.contains("-->") {
            continue;
        }
        if INDEX.is_match(s) || TIMESTAMP.is_match(s) {
            continue;
        }
        let s = TAG.replace_all(s, "");
        let s = s
            .replace("&amp;", "&")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"");
        lines.push(s.to_string());
    }
    lines.join("\n")
}

/// Python `_fetch_yt_lyrics` (L118-150): captions for `en`/`en-US`/`en-GB`
/// (else the first language) in vtt/srt/json3/srv* preference order, else a
/// ≥4-line excerpt of the description with URL lines removed.
async fn fetch_yt_lyrics(info: &Value) -> String {
    let empty = Value::Null;
    let captions = non_empty_obj(info.get("subtitles"))
        .or_else(|| non_empty_obj(info.get("automatic_captions")))
        .unwrap_or(&empty);

    // Python `for lang in (...): … else: first value` — a present-but-null
    // language key counts as "found" and yields no tracks.
    let tracks: Vec<Value> = match ["en", "en-US", "en-GB"]
        .iter()
        .find_map(|l| captions.get(*l))
    {
        Some(Value::Array(a)) => a.clone(),
        Some(_) => Vec::new(),
        None => captions
            .as_object()
            .and_then(|o| o.values().next())
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
    };

    for pref in ["vtt", "srt", "json3", "srv1", "srv2", "srv3"] {
        for t in &tracks {
            let Some(obj) = t.as_object() else { continue };
            if obj.get("ext").and_then(Value::as_str) != Some(pref) {
                continue;
            }
            let Some(url) = obj.get("url").and_then(Value::as_str) else {
                continue;
            };
            if let Some(text) = fetch_text(url).await {
                let result = caption_to_text(&text, pref);
                if !result.trim().is_empty() {
                    return result;
                }
            }
        }
    }

    let desc = info
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("");
    let lines: Vec<&str> = desc
        .split('\n')
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("http"))
        .collect();
    if lines.len() >= 4 {
        lines.join("\n")
    } else {
        String::new()
    }
}

/// Python truthiness for the `subtitles or automatic_captions or {}` chain.
fn non_empty_obj(v: Option<&Value>) -> Option<&Value> {
    v.filter(|v| v.as_object().is_some_and(|o| !o.is_empty()))
}

// ── Tag writing (Python `_write_tags` L152-226, mutagen → lofty) ────────────

/// Everything `_write_tags` writes; `fmt` is not needed because lofty picks
/// the container from the file itself (Python needed a per-format branch).
struct TagInput {
    title: String,
    artist: String,
    album: String,
    year: String,
    genre: String,
    track_num: String,
    cover: Option<(String, Vec<u8>)>,
    lyrics: String,
}

/// Runs the lofty writes off the async runtime (same pattern as
/// `scanner::process_file`'s metadata parse).
async fn write_tags(path: &std::path::Path, input: TagInput) -> anyhow::Result<()> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || write_tags_blocking(&path, input)).await?
}

fn write_tags_blocking(path: &std::path::Path, t: TagInput) -> anyhow::Result<()> {
    use lofty::config::WriteOptions;
    use lofty::file::{AudioFile, TaggedFileExt};
    use lofty::picture::{MimeType, Picture, PictureType};
    use lofty::tag::{ItemKey, Tag};

    let mut tf = lofty::read_from_path(path)?;
    // Python creates a fresh `ID3()` when the file has no tag (L156-158).
    if tf.primary_tag().is_none() && tf.first_tag().is_none() {
        let _ = tf.insert_tag(Tag::new(tf.primary_tag_type()));
    }
    // Two-phase borrow: the closure in `or_else` would keep `tf` mutably
    // borrowed while `primary_tag_mut` is still live.
    let tag = if tf.primary_tag().is_some() {
        tf.primary_tag_mut().expect("checked above")
    } else {
        tf.first_tag_mut()
            .ok_or_else(|| anyhow::anyhow!("no writable tag in {}", path.display()))?
    };

    // TIT2/TPE1/TALB/TDRC/TCON/TRCK (mp3), title/artist/… (flac, opus),
    // ©nam/©ART/… (m4a) — lofty re-maps ItemKeys per container.
    tag.insert_text(ItemKey::TrackTitle, t.title);
    tag.insert_text(ItemKey::TrackArtist, t.artist);
    if !t.album.is_empty() {
        tag.insert_text(ItemKey::AlbumTitle, t.album);
    }
    if !t.year.is_empty() {
        // Python: TDRC (mp3) / date (flac, opus) / ©day (m4a).
        if !tag.insert_text(ItemKey::RecordingDate, t.year.clone()) {
            tag.insert_text(ItemKey::Year, t.year);
        }
    }
    if !t.genre.is_empty() {
        tag.insert_text(ItemKey::Genre, t.genre);
    }
    if !t.track_num.is_empty() {
        tag.insert_text(ItemKey::TrackNumber, t.track_num);
    }
    if !t.lyrics.is_empty() {
        // Python: USLT (mp3) / lyrics (flac, opus) / ©lyr (m4a); the
        // scanner reads Lyrics and falls back to UnsyncLyrics.
        if !tag.insert_text(ItemKey::Lyrics, t.lyrics.clone()) {
            tag.insert_text(ItemKey::UnsyncLyrics, t.lyrics);
        }
    }
    if let Some((mime, data)) = t.cover {
        let mime = match mime.as_str() {
            "image/png" => MimeType::Png,
            "image/webp" => MimeType::Unknown("image/webp".to_string()),
            _ => MimeType::Jpeg,
        };
        tag.push_picture(
            Picture::unchecked(data)
                .pic_type(PictureType::CoverFront)
                .mime_type(mime)
                .build(),
        );
    }
    // mutagen's `ID3.save()` defaults to ID3v2.3 — match it so imported
    // files look the same as the Python server's.
    tf.save_to_path(path, WriteOptions::new().use_id3v23(true))?;
    Ok(())
}

// ── Unit tests ───────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn err(url: &str) -> String {
        validate_import_url(url).unwrap_err().to_string()
    }

    // ── validate_import_url (urlparse parity) ──

    #[test]
    fn validate_rejects_non_http_schemes() {
        let allowed = "URL scheme '{}' not allowed. Only http/https URLs are supported.";
        assert_eq!(err("ftp://example.com/x"), allowed.replace("{}", "ftp"));
        assert_eq!(err("mailto:a@b.c"), allowed.replace("{}", "mailto"));
        assert_eq!(
            err("javascript:alert(1)"),
            allowed.replace("{}", "javascript")
        );
        // urlparse reads a scheme from any `letter…:` prefix — even a drive
        // letter, so a Windows path gets rejected with scheme `c`.
        assert_eq!(err("C:\\music\\x.mp3"), allowed.replace("{}", "c"));
        assert_eq!(err(""), allowed.replace("{}", ""));
        // Protocol-relative: netloc exists but scheme doesn't (urlparse too).
        assert_eq!(err("//example.com"), allowed.replace("{}", ""));
        // Scheme must start with a letter (urlparse rejects `8080:` as scheme).
        assert_eq!(err("8080://x"), allowed.replace("{}", ""));
    }

    #[test]
    fn validate_accepts_http_urls() {
        for ok in [
            "https://example.com",
            "http://example.com/path?x=1#f",
            "HTTPS://Example.COM/Path",
            "http://user@host:8080/p",
            "https://example.com:443",
            "https://sub.example.co.uk/a/b",
        ] {
            validate_import_url(ok).unwrap_or_else(|e| panic!("{ok}: {e}"));
        }
    }

    #[test]
    fn validate_rejects_missing_host() {
        // urlsplit leaves netloc empty for all of these.
        for bad in [
            "https:///path",
            "https:/path",
            "https://",
            "https:?q=1",
            "https:example.com",
        ] {
            assert_eq!(err(bad), "Invalid URL: no hostname", "{bad}");
        }
    }

    // ── cleanup_old_jobs (Python `done_jobs[:-50]`) ──

    fn job_with_status(status: &str) -> DownloadJob {
        let mut j = DownloadJob::single();
        j.status = status.to_string();
        j
    }

    #[test]
    fn cleanup_drops_oldest_finished_beyond_50() {
        let mut jobs: Vec<(String, DownloadJob)> = Vec::new();
        for i in 0..60 {
            jobs.push((format!("f{i:02}"), job_with_status("done")));
        }
        for i in 0..20 {
            jobs.push((format!("q{i:02}"), job_with_status("queued")));
        }
        cleanup_old_jobs(&mut jobs);
        let ids: Vec<&str> = jobs.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(jobs.len(), 70, "60 finished - 10 dropped + 20 running");
        assert!(!ids.contains(&"f00") && !ids.contains(&"f09"));
        assert!(ids.contains(&"f10") && ids.contains(&"f59"));
        assert!(ids.contains(&"q00") && ids.contains(&"q19"));
        // Insertion order preserved: oldest kept finished job is still first.
        assert_eq!(ids[0], "f10");
    }

    #[test]
    fn cleanup_counts_finished_interleaved_with_running() {
        let mut jobs: Vec<(String, DownloadJob)> = Vec::new();
        for i in 0..30 {
            jobs.push((format!("a{i:02}"), job_with_status("error")));
        }
        for i in 0..10 {
            jobs.push((format!("r{i:02}"), job_with_status("downloading")));
        }
        for i in 0..30 {
            jobs.push((format!("b{i:02}"), job_with_status("done")));
        }
        cleanup_old_jobs(&mut jobs);
        let ids: Vec<&str> = jobs.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(jobs.len(), 60, "60 finished - 10 dropped + 10 running");
        // The 10 dropped are the *oldest finished* (a00-a09), not the running ones.
        assert!(!ids.contains(&"a00") && !ids.contains(&"a09"));
        assert!(ids.contains(&"a10") && ids.contains(&"b29") && ids.contains(&"r00"));
    }

    #[test]
    fn cleanup_keeps_everything_under_the_limit() {
        let mut jobs = vec![
            ("a".to_string(), job_with_status("done")),
            ("b".to_string(), job_with_status("queued")),
            ("c".to_string(), job_with_status("error")),
        ];
        cleanup_old_jobs(&mut jobs);
        assert_eq!(jobs.len(), 3);
    }

    // ── parse_progress ──

    #[test]
    fn parse_progress_reads_percent_lines_only() {
        assert_eq!(
            parse_progress("[download]  45.2% of 10.00MiB at 2.00MiB/s ETA 00:05"),
            Some(45.2)
        );
        assert_eq!(
            parse_progress("[download] 100% of 5.00MiB in 00:03"),
            Some(100.0)
        );
        assert_eq!(
            parse_progress("[download]   0.0% of ~ 10.00MiB at  1.00MiB/s ETA 00:10"),
            Some(0.0)
        );
        // Rounding parity with Python `round(pct, 1)`.
        assert_eq!(
            parse_progress("[download]  33.333333% of 3.00MiB"),
            Some(33.3)
        );
        // Non-progress lines are ignored.
        assert_eq!(parse_progress("[download] Destination: /x/y.mp3"), None);
        assert_eq!(
            parse_progress("[download] /x/y.mp3 has already been downloaded"),
            None
        );
        assert_eq!(
            parse_progress("[Merger] Merging formats into \"/x/y.mp4\""),
            None
        );
        assert_eq!(parse_progress("  45.2% without marker"), None);
        assert_eq!(parse_progress(""), None);
    }

    // ── sanitize (Python `_sanitize`) ──

    #[test]
    fn sanitize_strips_forbidden_chars_and_truncates() {
        assert_eq!(sanitize("a<b>c:d\"e/f\\g|h?i*j"), "abcdefghij");
        assert_eq!(sanitize("  spaced  "), "spaced");
        assert_eq!(sanitize(""), "Unknown");
        assert_eq!(sanitize("   "), "Unknown");
        assert_eq!(sanitize("<>:\"/\\|?*"), "Unknown");
        let long = "x".repeat(250);
        assert_eq!(sanitize(&long).len(), 200);
        // Truncation happens after cleaning.
        assert_eq!(sanitize(&format!("{}yyy", "z".repeat(199))).len(), 200);
    }

    // ── first_str (Python `a or b or ""`) ──

    #[test]
    fn first_str_falls_through_empty_and_zero() {
        let v = json!({"a": "", "b": 0, "c": "kept", "d": null, "e": 42, "f": 0.0});
        assert_eq!(first_str(&v, &["a", "b", "c"]), Some("kept".into()));
        assert_eq!(first_str(&v, &["d", "e"]), Some("42".into()));
        assert_eq!(first_str(&v, &["d", "f"]), None, "0.0 is falsy too");
        assert_eq!(first_str(&v, &["missing"]), None);
        // Numbers are stringified (Python `str(...)`).
        assert_eq!(first_str(&json!({"n": 2024}), &["n"]), Some("2024".into()));
    }

    // ── caption_to_text (Python L79-116) ──

    #[test]
    fn caption_to_text_parses_json3() {
        let data = r#"{"events":[
            {"segs":[{"utf8":"Hello "},{"utf8":"world"}]},
            {"segs":[{"utf8":"\n"}]},
            {"segs":[{"utf8":"Second line"}]},
            {}
        ]}"#;
        // Python trims each seg and joins with "\n" (so per-seg splits become
        // separate lines), empty segs are dropped.
        assert_eq!(caption_to_text(data, "json3"), "Hello\nworld\nSecond line");
        assert_eq!(caption_to_text("not json", "json3"), "");
    }

    #[test]
    fn caption_to_text_cleans_vtt() {
        let vtt = "WEBVTT\nKind: captions\nLanguage: en\n\n00:00:01.000 --> 00:00:03.000\n1\n<v Roger>Hi <b>there</b>\n\n00:00:03.000 --> 00:00:05.000\nSecond &amp; final\n";
        assert_eq!(caption_to_text(vtt, "vtt"), "Hi there\nSecond & final");
        // Same cleanup for srt (with numeric indices).
        let srt = "1\n00:00:01,000 --> 00:00:03,000\nA &lt;tag&gt; line\n";
        assert_eq!(caption_to_text(srt, "srt"), "A <tag> line");
    }

    // ── yt_error_message ──

    #[test]
    fn yt_error_message_prefers_error_line() {
        assert_eq!(
            yt_error_message("warning: x\nERROR: Unsupported URL: https://x\n", Some(1)),
            "ERROR: Unsupported URL: https://x"
        );
        assert_eq!(
            yt_error_message("some output\nlast stderr line\n", Some(2)),
            "last stderr line"
        );
        assert_eq!(
            yt_error_message("", Some(3)),
            "yt-dlp failed with exit code 3"
        );
        assert_eq!(yt_error_message("", None), "yt-dlp failed");
    }

    // ── new_job_id (Python `uuid.uuid4().hex[:12]`) ──

    #[test]
    fn job_ids_are_12_hex_chars() {
        for _ in 0..20 {
            let id = new_job_id();
            assert_eq!(id.len(), 12, "{id}");
            assert!(id.chars().all(|c| c.is_ascii_hexdigit()), "{id}");
        }
    }

    // ── DownloadJob serialization (Python job dicts L1339/L1366) ──

    #[test]
    fn single_job_serializes_exactly_like_python() {
        let v = serde_json::to_value(DownloadJob::single()).unwrap();
        assert_eq!(
            v,
            json!({"status": "queued", "progress": 0.0, "title": null, "error": null})
        );
    }

    #[test]
    fn album_job_serializes_all_fields() {
        let v = serde_json::to_value(DownloadJob::album("A - B".into())).unwrap();
        assert_eq!(v["status"], "queued");
        assert_eq!(v["progress"], 0.0);
        assert_eq!(v["title"], "A - B");
        assert_eq!(v["error"], serde_json::Value::Null);
        assert_eq!(v["total"], 0);
        assert_eq!(v["current"], 0);
        assert_eq!(v["current_title"], "");
        assert_eq!(v["downloaded"], 0);
        assert!(!DownloadJob::single().finished());
        let mut j = DownloadJob::single();
        j.status = "done".into();
        assert!(j.finished());
        j.status = "error".into();
        assert!(j.finished());
        j.status = "importing".into();
        assert!(!j.finished());
    }

    // ── format table (Python `_FORMAT_OPTIONS` L43-51) ──

    #[test]
    fn format_table_matches_python_keys() {
        let mut keys: Vec<&str> = FORMATS.iter().map(|(k, _)| *k).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["aac", "flac", "mkv", "mp3", "mp4", "opus", "wav"]);
        assert!(fmt_cfg("mp3").is_some() && fmt_cfg("flac").is_some());
        assert!(fmt_cfg("m4a").is_none(), "m4a is not a selectable format");
        // Video formats carry the video flag (drives format string + skip of
        // postprocessing in the single-URL worker).
        assert!(fmt_cfg("mp4").unwrap().is_video);
        assert!(fmt_cfg("mkv").unwrap().is_video);
        assert!(!fmt_cfg("wav").unwrap().is_video);
    }
}
