//! Streaming: `/api/stream/{id}` (original + ffmpeg transcode tiers),
//! `/api/cover/{id}` and the `/api/download/*` zip endpoints. Byte-compatible
//! with Python `routes/streaming.py`.

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderName, HeaderValue, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use serde::Deserialize;
use std::path::{Path as FsPath, PathBuf};
use std::pin::Pin;
use std::task::{Context, Poll};
use tower::ServiceExt;
use tower_http::services::ServeFile;

use crate::auth::extractors::DownloadUser;
use crate::error::{AppError, AppResult};
use crate::state::AppState;
use crate::util::{album_key_sql, strip_featured_artist};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/stream/{track_id}", get(stream_track))
        .route("/api/cover/{track_id}", get(get_cover))
        .route("/api/download/album", get(download_album))
        .route("/api/download/tracks-zip", get(download_tracks_zip))
        .route(
            "/api/download/track-zip/{track_id}",
            get(download_track_zip),
        )
        .route(
            "/api/download/playlist/{playlist_id}",
            get(download_playlist),
        )
}

/// (quality, codec, bitrate) — mirrors Python `TRANSCODE_MAP`.
/// All tiers are libopus → ogg; `original` is absent (never transcoded).
const TRANSCODE_MAP: &[(&str, &str, &str)] = &[
    ("high", "libopus", "192k"),
    ("medium", "libopus", "128k"),
    ("low", "libopus", "96k"),
    ("voice", "libopus", "64k"),
];

/// Resolved once: `which ffmpeg`, or None (mirrors Python `shutil.which`).
fn ffmpeg_path() -> Option<&'static str> {
    use std::sync::OnceLock;
    static PATH: OnceLock<Option<String>> = OnceLock::new();
    PATH.get_or_init(|| {
        std::process::Command::new("which")
            .arg("ffmpeg")
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty())
    })
    .as_deref()
}

fn transcode_cfg(quality: &str) -> Option<(&'static str, &'static str)> {
    TRANSCODE_MAP
        .iter()
        .find(|(q, _, _)| *q == quality)
        .map(|(_, codec, bitrate)| (*codec, *bitrate))
}

/// Same extension → media-type table as Python `_media_type_for`.
fn media_type_for(path: &FsPath, quality: &str) -> &'static str {
    if quality != "original" && transcode_cfg(quality).is_some() {
        // Every tier is libopus → ogg container.
        return "audio/ogg";
    }
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("mp3") => "audio/mpeg",
        Some("flac") => "audio/flac",
        Some("ogg") | Some("opus") => "audio/ogg",
        Some("m4a") => "audio/mp4",
        Some("wav") => "audio/wav",
        Some("wma") => "audio/x-ms-wma",
        Some("aac") => "audio/aac",
        _ => "application/octet-stream",
    }
}

/// Python `_within_music_dir`: canonical path must live under MUSIC_DIR.
pub(crate) fn within_music_dir(path: &FsPath, music_dir: &FsPath) -> bool {
    let (Ok(canon), Ok(music)) = (path.canonicalize(), music_dir.canonicalize()) else {
        return false;
    };
    canon.starts_with(&music)
}

#[derive(Deserialize)]
pub struct StreamQuery {
    #[serde(default = "default_quality")]
    quality: String,
}

fn default_quality() -> String {
    "high".to_string()
}

async fn stream_track(
    State(app): State<AppState>,
    Path(track_id): Path<i64>,
    Query(q): Query<StreamQuery>,
    req: Request<Body>,
) -> AppResult<Response> {
    let row: Option<(String,)> = sqlx::query_as("SELECT file_path FROM tracks WHERE id = ?")
        .bind(track_id)
        .fetch_optional(&app.pool)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;
    let Some((file_path,)) = row else {
        return Err(AppError::NotFound("Track not found".into()));
    };

    // Python resolves before the exists check (symlinks followed).
    let path = tokio::fs::canonicalize(FsPath::new(&file_path))
        .await
        .map_err(|_| AppError::NotFound("File not found on disk".into()))?;

    if !within_music_dir(&path, &app.config.music_dir) {
        return Err(AppError::Forbidden("Forbidden".into()));
    }

    let quality = q.quality.as_str();
    let wants_transcode = quality != "original" && transcode_cfg(quality).is_some();

    if wants_transcode && ffmpeg_path().is_some() {
        return Ok(transcode_response(app, path, quality).await);
    }

    // Original (or no ffmpeg): ServeFile gives native Range/206 + Accept-Ranges,
    // same as Starlette FileResponse.
    let media = media_type_for(&path, "original");
    let mut resp = match ServeFile::new(&path).oneshot(req).await {
        Ok(r) => r.map(Body::new),
        Err(_) => return Err(AppError::NotFound("File not found on disk".into())),
    };
    if let Ok(ct) = HeaderValue::from_str(media) {
        resp.headers_mut().insert(header::CONTENT_TYPE, ct);
    }
    Ok(resp)
}

/// ffmpeg → stdout → chunked body. The permit + child live inside the
/// AsyncRead wrapper so they're dropped (→ killed) only when the body ends.
async fn transcode_response(app: AppState, path: PathBuf, quality: &str) -> Response {
    let (codec, bitrate) = transcode_cfg(quality).expect("checked by caller");
    let ffmpeg = ffmpeg_path().expect("checked by caller");
    let fmt = if codec == "libopus" { "ogg" } else { "mp3" };

    // Queue like Python's `async with semaphore` — wait for a free slot.
    let permit = match app.transcode_sem.clone().acquire_owned().await {
        Ok(p) => p,
        Err(_) => return serve_original_fallback(&path).await,
    };

    let child = tokio::process::Command::new(ffmpeg)
        .arg("-i")
        .arg(&path)
        .args(["-f", fmt, "-acodec", codec, "-ab", bitrate])
        .args(["-vn", "-nostdin", "-loglevel", "error", "-"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn();

    let mut child = match child {
        Ok(c) => c,
        Err(_) => return serve_original_fallback(&path).await,
    };
    let stdout = match child.stdout.take() {
        Some(s) => s,
        None => return serve_original_fallback(&path).await,
    };

    let guarded = GuardedStdout {
        stdout,
        _child: ChildGuard(child),
        _permit: PermitGuard { _permit: permit },
    };
    let body = Body::from_stream(tokio_util::io::ReaderStream::new(guarded));

    let media = media_type_for(&path, quality);
    let mut resp = Response::new(body);
    *resp.status_mut() = StatusCode::OK;
    resp.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_str(media).unwrap());
    resp.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("inline"),
    );
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    resp.headers_mut().insert(
        HeaderName::from_static("x-transcoded"),
        HeaderValue::from_str(quality).unwrap(),
    );
    resp
}

/// Dropping this kills ffmpeg (Python's post-stream cleanup).
struct ChildGuard(tokio::process::Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.start_kill();
    }
}

struct PermitGuard {
    /// Held for the stream lifetime; released on drop.
    _permit: tokio::sync::OwnedSemaphorePermit,
}

/// stdout reader that owns the child + semaphore permit for its lifetime.
struct GuardedStdout {
    stdout: tokio::process::ChildStdout,
    _child: ChildGuard,
    _permit: PermitGuard,
}

impl tokio::io::AsyncRead for GuardedStdout {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        // GuardedStdout is Unpin (all fields Unpin).
        Pin::new(&mut self.get_mut().stdout).poll_read(cx, buf)
    }
}

async fn serve_original_fallback(path: &FsPath) -> Response {
    let media = media_type_for(path, "original");
    match ServeFile::new(path)
        .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
        .await
    {
        Ok(resp) => {
            let mut resp = resp.map(Body::new);
            if let Ok(ct) = HeaderValue::from_str(media) {
                resp.headers_mut().insert(header::CONTENT_TYPE, ct);
            }
            resp
        }
        Err(_) => (StatusCode::NOT_FOUND, "file not found").into_response(),
    }
}

// ── Cover ────────────────────────────────────────────────────────────────────

async fn get_cover(State(app): State<AppState>, Path(track_id): Path<i64>) -> Response {
    // Phase 5: a failed lookup used to `.ok()` its way into the placeholder
    // branch, so a broken DB looked exactly like "this track has no cover".
    let row: Option<(Option<String>,)> =
        match sqlx::query_as("SELECT cover_hash FROM tracks WHERE id = ?")
            .bind(track_id)
            .fetch_optional(&app.pool)
            .await
        {
            Ok(row) => row,
            Err(e) => {
                tracing::error!(error = %e, track_id, "cover lookup failed");
                return (StatusCode::INTERNAL_SERVER_ERROR, "database error").into_response();
            }
        };

    // 1) cover_hash file in covers dir
    if let Some((Some(hash),)) = row.filter(|(h,)| h.is_some()) {
        for ext in ["jpg", "png", "webp"] {
            let p = app.config.covers_dir.join(format!("{hash}.{ext}"));
            if p.exists() {
                return file_response(&p, cover_mime(ext), "public, max-age=86400").await;
            }
        }
    }

    // 2) legacy {track_id}.{ext} fallback
    for ext in ["jpg", "png", "webp"] {
        let p = app.config.covers_dir.join(format!("{track_id}.{ext}"));
        if p.exists() {
            return file_response(&p, cover_mime(ext), "public, max-age=86400").await;
        }
    }

    // 3) static placeholder
    // Phase 5: runtime install root (was `env!("CARGO_MANIFEST_DIR")`).
    let placeholder = crate::config::base_dir().join("static/placeholder-cover.svg");
    file_response(&placeholder, "image/svg+xml", "public, max-age=3600").await
}

pub(crate) fn cover_mime(ext: &str) -> &'static str {
    match ext {
        "png" => "image/png",
        "webp" => "image/webp",
        _ => "image/jpeg",
    }
}

pub(crate) async fn file_response(
    path: &FsPath,
    mime: &'static str,
    cache: &'static str,
) -> Response {
    match tokio::fs::read(path).await {
        Ok(bytes) => {
            let mut resp = (StatusCode::OK, bytes).into_response();
            resp.headers_mut()
                .insert(header::CONTENT_TYPE, HeaderValue::from_str(mime).unwrap());
            resp.headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
            resp
        }
        Err(_) => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

// ── Zip downloads ────────────────────────────────────────────────────────────
//
// Python `_stream_zip` builds the archive on a spooled temp file and streams
// it; we do the same (anonymous delete-on-close temp file, spooled through
// `zip`'s deflate) and stream it back with `ReaderStream`.

/// One archive entry: source file on disk + name inside the zip.
struct ZipEntry {
    src: PathBuf,
    arcname: String,
}

/// Python `_zip_filename`: keep alnum/` _-`, everything else → `_`.
fn zip_filename(name: &str) -> String {
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, ' ' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect::<String>()
        .trim()
        .to_string();
    if safe.is_empty() {
        "download.zip".to_string()
    } else {
        format!("{safe}.zip")
    }
}

/// Python `_track_arcname`: `NN - title.ext` (disc-prefixed past disc 1).
fn track_arcname(
    disc: Option<i64>,
    track: Option<i64>,
    title: &Option<String>,
    path: &FsPath,
) -> String {
    let prefix = match disc.filter(|d| *d > 1) {
        Some(d) => format!("{}-{:02}", d, track.unwrap_or(0)),
        None => format!("{:02}", track.unwrap_or(0)),
    };
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let name = title
        .as_deref()
        .filter(|t| !t.is_empty())
        .unwrap_or(stem.as_str());
    let ext = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    sanitize_arcname(&format!("{prefix} - {name}{ext}"))
}

/// Python single-file arcname: `title.ext` (falls back to the file stem).
fn single_arcname(title: &Option<String>, path: &FsPath) -> String {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let name = title
        .as_deref()
        .filter(|t| !t.is_empty())
        .unwrap_or(stem.as_str());
    let ext = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    sanitize_arcname(&format!("{name}{ext}"))
}

/// Keep alnum/` ._-` (zip entry names must not contain path separators).
fn sanitize_arcname(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, ' ' | '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Build the zip on a delete-on-close temp file (Python's spooled temp file;
/// runs in `spawn_blocking` so big archives don't stall the runtime).
fn build_zip(entries: Vec<ZipEntry>) -> std::io::Result<tokio::fs::File> {
    use std::collections::HashSet;
    use std::io::Seek;

    let file = tempfile::tempfile()?;
    let mut writer = zip::ZipWriter::new(file);
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    // The zip crate rejects duplicate names (Python's zipfile allows them);
    // tracks with identical title+track_number would otherwise 500.
    let mut used: HashSet<String> = HashSet::new();
    for entry in entries {
        let mut name = entry.arcname;
        if !used.insert(name.clone()) {
            let (stem, ext) = match name.rfind('.') {
                Some(i) if i > 0 => (name[..i].to_string(), name[i..].to_string()),
                _ => (name.clone(), String::new()),
            };
            let mut n = 2;
            loop {
                let candidate = format!("{stem} ({n}){ext}");
                if used.insert(candidate.clone()) {
                    name = candidate;
                    break;
                }
                n += 1;
            }
        }
        writer.start_file(name.as_str(), opts)?;
        let mut src = std::fs::File::open(&entry.src)?;
        std::io::copy(&mut src, &mut writer)?;
    }
    let mut file = writer.finish()?;
    // The writer stops at the end of the archive — rewind so the response
    // stream starts at byte 0 (Python's `tmp.seek(0)`).
    file.seek(std::io::SeekFrom::Start(0))?;
    Ok(tokio::fs::File::from_std(file))
}

/// Stream a built zip as an attachment response.
async fn zip_response(entries: Vec<ZipEntry>, filename: String) -> AppResult<Response> {
    let file = tokio::task::spawn_blocking(move || build_zip(entries))
        .await
        .map_err(|e| AppError::Internal(e.into()))?
        .map_err(|e| AppError::Internal(e.into()))?;

    let body = Body::from_stream(tokio_util::io::ReaderStream::new(file));
    let mut resp = Response::new(body);
    *resp.status_mut() = StatusCode::OK;
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/zip"),
    );
    let cd = format!("attachment; filename=\"{filename}\"");
    let cd = HeaderValue::from_str(&cd)
        .unwrap_or_else(|_| HeaderValue::from_static("attachment; filename=\"download.zip\""));
    resp.headers_mut().insert(header::CONTENT_DISPOSITION, cd);
    Ok(resp)
}

/// `(file_path, disc_number, track_number, title)` — row shape shared by all
/// four download queries (Python `SELECT file_path, disc_number, ...`).
type TrackRow = (String, Option<i64>, Option<i64>, Option<String>);

/// DB row → zip entries: missing files are skipped (Python `if path.exists()`);
/// a file that exists *outside* the music dir is a 403 (defense in depth —
/// Python's download path had no containment check at all).
fn collect_entries(
    app: &AppState,
    rows: Vec<TrackRow>,
    arcname_for: impl Fn(&Option<i64>, &Option<i64>, &Option<String>, &FsPath) -> String,
) -> AppResult<Vec<ZipEntry>> {
    let mut entries = Vec::new();
    for (file_path, disc, track, title) in rows {
        let path = PathBuf::from(&file_path);
        if !path.exists() {
            continue;
        }
        if !within_music_dir(&path, &app.config.music_dir) {
            return Err(AppError::Forbidden("Forbidden".into()));
        }
        entries.push(ZipEntry {
            src: path,
            // `FsPath::new` already yields `&Path` — no extra `&`.
            arcname: arcname_for(&disc, &track, &title, FsPath::new(&file_path)),
        });
    }
    Ok(entries)
}

fn rows_of(result: Result<Vec<TrackRow>, sqlx::Error>) -> AppResult<Vec<TrackRow>> {
    result.map_err(|e| AppError::Internal(e.into()))
}

#[derive(Deserialize)]
struct AlbumQuery {
    album: String,
    #[serde(default)]
    artist: Option<String>,
}

/// Python `download_album`.
async fn download_album(
    State(app): State<AppState>,
    DownloadUser(_user): DownloadUser,
    Query(q): Query<AlbumQuery>,
) -> AppResult<Response> {
    let rows = if let Some(artist) = q.artist.as_deref().filter(|a| !a.is_empty()) {
        // Phase 9: match on the featured-normalised album-artist key (the
        // same identity as list_albums) — the raw `artist = ?` missed every
        // "Korn ft. Ice Cube" track of a "Korn" album download.
        let sql = format!(
            "SELECT file_path, disc_number, track_number, title FROM tracks
             WHERE album = ? AND {key} = ?
             ORDER BY COALESCE(disc_number, 1), COALESCE(track_number, 999999), id",
            key = album_key_sql()
        );
        rows_of(
            sqlx::query_as(&sql)
                .bind(&q.album)
                .bind(strip_featured_artist(artist))
                .fetch_all(&app.pool)
                .await,
        )?
    } else {
        rows_of(
            sqlx::query_as(
                "SELECT file_path, disc_number, track_number, title FROM tracks
                 WHERE album = ?
                 ORDER BY COALESCE(disc_number, 1), COALESCE(track_number, 999999), id",
            )
            .bind(&q.album)
            .fetch_all(&app.pool)
            .await,
        )?
    };

    if rows.is_empty() {
        return Err(AppError::NotFound("No tracks found for this album".into()));
    }

    let suffix = q
        .artist
        .as_deref()
        .filter(|a| !a.is_empty())
        .map(|a| format!("_{a}"))
        .unwrap_or_default();
    let zip_name = zip_filename(&format!("{}{suffix}", q.album));
    let entries = collect_entries(&app, rows, |disc, track, title, path| {
        track_arcname(*disc, *track, title, path)
    })?;
    zip_response(entries, zip_name).await
}

#[derive(Deserialize)]
struct TracksZipQuery {
    ids: String,
}

/// Python `download_tracks_zip`.
async fn download_tracks_zip(
    State(app): State<AppState>,
    DownloadUser(_user): DownloadUser,
    Query(q): Query<TracksZipQuery>,
) -> AppResult<Response> {
    let ids: Vec<i64> = q
        .ids
        .split(',')
        .filter_map(|x| x.trim().parse::<i64>().ok())
        .collect();
    if ids.is_empty() {
        return Err(AppError::BadRequest("No valid track IDs".into()));
    }
    let placeholders = vec!["?"; ids.len()].join(",");
    let sql = format!(
        "SELECT file_path, disc_number, track_number, title FROM tracks
         WHERE id IN ({placeholders}) ORDER BY id"
    );
    let mut query = sqlx::query_as(&sql);
    for id in &ids {
        query = query.bind(id);
    }
    let rows = rows_of(query.fetch_all(&app.pool).await)?;
    if rows.is_empty() {
        return Err(AppError::NotFound("No tracks found".into()));
    }
    let entries = collect_entries(&app, rows, |disc, track, title, path| {
        track_arcname(*disc, *track, title, path)
    })?;
    zip_response(entries, "tracks.zip".to_string()).await
}

/// Python `download_track_zip`.
async fn download_track_zip(
    State(app): State<AppState>,
    DownloadUser(_user): DownloadUser,
    Path(track_id): Path<i64>,
) -> AppResult<Response> {
    let row: Option<TrackRow> = sqlx::query_as(
        "SELECT file_path, disc_number, track_number, title FROM tracks WHERE id = ?",
    )
    .bind(track_id)
    .fetch_optional(&app.pool)
    .await
    .map_err(|e| AppError::Internal(e.into()))?;
    let Some(row) = row else {
        return Err(AppError::NotFound("Track not found".into()));
    };

    let path = PathBuf::from(&row.0);
    if !path.exists() {
        return Err(AppError::NotFound("File not found on disk".into()));
    }
    if !within_music_dir(&path, &app.config.music_dir) {
        return Err(AppError::Forbidden("Forbidden".into()));
    }

    let zip_name = zip_filename(row.3.as_deref().unwrap_or("track"));
    let entries = vec![ZipEntry {
        arcname: single_arcname(&row.3, &path),
        src: path,
    }];
    zip_response(entries, zip_name).await
}

/// Python `download_playlist`.
async fn download_playlist(
    State(app): State<AppState>,
    DownloadUser(_user): DownloadUser,
    Path(playlist_id): Path<i64>,
) -> AppResult<Response> {
    let rows = rows_of(
        sqlx::query_as(
            "SELECT t.file_path, t.disc_number, t.track_number, t.title
             FROM tracks t JOIN playlist_tracks pt ON t.id = pt.track_id
             WHERE pt.playlist_id = ? ORDER BY pt.position",
        )
        .bind(playlist_id)
        .fetch_all(&app.pool)
        .await,
    )?;
    if rows.is_empty() {
        return Err(AppError::NotFound("No tracks in playlist".into()));
    }
    let name: Option<(String,)> = sqlx::query_as("SELECT name FROM playlists WHERE id = ?")
        .bind(playlist_id)
        .fetch_optional(&app.pool)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;

    let zip_name = zip_filename(name.map(|(n,)| n).as_deref().unwrap_or("playlist"));
    let entries = collect_entries(&app, rows, |disc, track, title, path| {
        track_arcname(*disc, *track, title, path)
    })?;
    zip_response(entries, zip_name).await
}
