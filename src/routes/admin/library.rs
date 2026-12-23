//! Admin library operations: upload, metadata edit, track delete, lyrics
//! ops (upload/delete/fetch/scan-all), album/artist listings, cover
//! re-extraction.

use axum::extract::{Multipart, Path, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::Path as FsPath;

use crate::auth::extractors::AdminUser;
use crate::error::{AppError, AppResult};
use crate::scanner::{extract_metadata, process_file, save_cover};
use crate::services::lyrics::fetch_from_lrclib;
use crate::state::{AppState, LyricsScanStatus};
use crate::util::album_key_sql;

pub fn router() -> Router<AppState> {
    // The upload handlers enforce their own dynamic limits (per-request total
    // from config/DB) while streaming; axum's default 2 MB body cap would
    // reject real audio files before any of that code runs.
    let uploads = Router::new()
        .route("/api/admin/upload", post(upload))
        .route("/api/admin/upload-json", post(upload_json))
        .route(
            "/api/admin/tracks/{track_id}/lyrics-upload",
            post(upload_lyrics),
        )
        .layer(axum::extract::DefaultBodyLimit::disable());

    Router::new()
        .merge(uploads)
        .route(
            "/api/admin/tracks/{track_id}/metadata",
            axum::routing::patch(update_metadata),
        )
        .route(
            "/api/admin/tracks/{track_id}/lyrics",
            axum::routing::delete(delete_lyrics),
        )
        .route(
            "/api/admin/tracks/{track_id}/lyrics/fetch",
            post(fetch_lyrics),
        )
        .route("/api/admin/lyrics/scan-all", post(scan_all_lyrics))
        .route("/api/admin/lyrics/scan-status", get(lyrics_scan_status))
        .route("/api/admin/albums", get(list_albums))
        .route("/api/admin/artists", get(list_artists))
        .route("/api/admin/albums/{album_name}", get(album_tracks))
        .route("/api/admin/re-extract-covers", post(re_extract_covers))
        .route(
            "/api/admin/tracks/{track_id}",
            axum::routing::delete(delete_track),
        )
}

// ── Upload ────────────────────────────────────────────────────────────────────

/// Python `AUDIO_EXTS` in admin.py, extended with `.opus` (the scanner has
/// always supported it; the Python upload list was missing it).
const UPLOAD_EXTS: [&str; 8] = ["mp3", "flac", "ogg", "opus", "m4a", "wav", "aac", "wma"];

/// Header bytes to collect before sniffing: a valid file whose first chunk is
/// shorter than the longest magic must not be rejected.
const SNIFF_BYTES: usize = 16;

/// Row shapes shared by the lyrics/album queries (clippy type_complexity).
type LyricsMetaRow = (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    String,
    Option<f64>,
);
type LyricsMetaIdRow = (
    i64,
    Option<String>,
    Option<String>,
    Option<String>,
    String,
    Option<f64>,
);
type AlbumRow = (String, String, i64, Option<f64>, Option<i64>);
type AlbumTracksRow = (
    i64,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<f64>,
    Option<i64>,
    Option<i64>,
);

/// Python `_is_audio_content()`: ftyp (MP4/M4A), MPEG sync, or magic bytes.
/// Added: ASF/WMA header GUID prefix (`3026B275-8E66-CF11-…`) — `.wma` is in
/// `UPLOAD_EXTS` but Python's sniff never matched it, so every WMA upload
/// failed with "Invalid audio file".
fn is_audio_content(data: &[u8]) -> bool {
    if data.len() < 8 {
        return false;
    }
    if &data[4..8] == b"ftyp" {
        return true;
    }
    if data[0] == 0xFF && (data[1] & 0xE0) == 0xE0 {
        return true;
    }
    for magic in [
        b"ID3".as_slice(),
        b"fLaC",
        b"OggS",
        b"RIFF",
        b"\x30\x26\xB2\x75", // ASF/WMA (WMA = lossy ASF)
    ] {
        if data.starts_with(magic) {
            return true;
        }
    }
    false
}

/// Effective upload cap: env `MOIDIFY_MAX_UPLOAD_SIZE` (already folded into
/// `config.max_upload_size` by `Config::load`) > DB `settings.max_upload_size`
/// > config.json/default — same precedence as Python `config.py`.
async fn effective_max_upload_size(app: &AppState) -> i64 {
    if std::env::var("MOIDIFY_MAX_UPLOAD_SIZE").is_ok() {
        return app.config.max_upload_size;
    }
    let row: Option<(String,)> =
        sqlx::query_as("SELECT value FROM settings WHERE key = 'max_upload_size'")
            .fetch_optional(&app.pool)
            .await
            .ok()
            .flatten();
    row.and_then(|(v,)| v.parse::<i64>().ok())
        .unwrap_or(app.config.max_upload_size)
}

/// Python `admin_upload` — streams each part to `<name>.part`, sniffs the
/// header bytes, enforces the per-request total cap, then swaps the file in
/// via `install_upload` (which restores the previous file if reprocessing
/// fails, instead of destroying it like the old flow did).
async fn upload(
    State(app): State<AppState>,
    AdminUser(_user): AdminUser,
    mut multipart: Multipart,
) -> AppResult<Json<Value>> {
    let max_size = effective_max_upload_size(&app).await;
    let mut imported: Vec<String> = Vec::new();
    let mut total_size: i64 = 0;

    while let Some(mut field) = multipart
        .next_field()
        .await
        .map_err(|e| AppError::BadRequest(format!("multipart: {e}")))?
    {
        if field.name() != Some("files") {
            continue;
        }
        let Some(filename) = field.file_name().map(str::to_string) else {
            continue;
        };
        let ext = FsPath::new(&filename)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();
        if !UPLOAD_EXTS.contains(&ext.as_str()) {
            continue;
        }
        let Some(base) = FsPath::new(&filename).file_name() else {
            continue;
        };

        let dest = app.config.music_dir.join(base);
        let temp = dest.with_file_name(format!("{}.part", base.to_string_lossy()));

        // Stream chunks to the temp file (Python reads 64 KiB at a time).
        let mut fh = tokio::fs::File::create(&temp)
            .await
            .map_err(|e| AppError::Internal(e.into()))?;
        // Collect header bytes until the magic can be checked: a valid file
        // whose first chunk was shorter than 8 bytes used to be rejected.
        let mut header: Vec<u8> = Vec::new();
        let mut sniffed = false;
        let mut file_size: i64 = 0;
        let mut reject: Option<AppError> = None;
        loop {
            let chunk = field
                .chunk()
                .await
                .map_err(|e| AppError::BadRequest(format!("read file: {e}")))?
                .map(|b| b.to_vec());
            let Some(chunk) = chunk else { break };
            if !sniffed {
                header.extend_from_slice(&chunk);
                if header.len() >= SNIFF_BYTES {
                    sniffed = true;
                    if !is_audio_content(&header) {
                        reject = Some(AppError::UnsupportedMediaType(format!(
                            "Invalid audio file: {filename}"
                        )));
                        break;
                    }
                }
            }
            file_size += chunk.len() as i64;
            total_size += chunk.len() as i64;
            if file_size > max_size || total_size > max_size {
                let limit_gb = max_size as f64 / (1024.0 * 1024.0 * 1024.0);
                reject = Some(AppError::PayloadTooLarge(format!(
                    "File too large (max {limit_gb:.1} GB)"
                )));
                break;
            }
            tokio::io::AsyncWriteExt::write_all(&mut fh, &chunk)
                .await
                .map_err(|e| AppError::Internal(e.into()))?;
        }
        drop(fh);

        // Files too small to reach SNIFF_BYTES are sniffed with what arrived.
        if reject.is_none() && !sniffed && !is_audio_content(&header) {
            reject = Some(AppError::UnsupportedMediaType(format!(
                "Invalid audio file: {filename}"
            )));
        }
        if let Some(err) = reject {
            let _ = tokio::fs::remove_file(&temp).await;
            // Python parity: one bad file aborts the whole request (415/413).
            return Err(err);
        }

        if let Err(msg) = install_upload(&app, &dest, &temp).await {
            imported.push(format!("{filename}: error - {msg}"));
        } else {
            imported.push(filename);
        }
    }
    Ok(Json(json!({ "imported": imported })))
}

/// Swap `temp` into `dest` and re-extract metadata.
///
/// The previous file is moved aside to `<name>.prev` first and only deleted
/// after a successful reprocess; on failure it is restored. The old DB row is
/// never deleted: `process_file(.., force = true)` updates it in place, so the
/// track id — and with it favorites, playlists and play counts — survives a
/// re-upload. (The old flow deleted the file *and* the row up front, so a
/// failed reprocess destroyed the existing track completely.)
async fn install_upload(app: &AppState, dest: &FsPath, temp: &FsPath) -> Result<(), String> {
    let name = dest
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let prev = dest.with_file_name(format!("{name}.prev"));

    let mut backed_up = false;
    let outcome: Result<(), String> = async {
        if dest.exists() {
            // Clear any stale backup left by an earlier crash.
            let _ = tokio::fs::remove_file(&prev).await;
            tokio::fs::rename(dest, &prev)
                .await
                .map_err(|e| format!("replace: {e}"))?;
            backed_up = true;
        }
        tokio::fs::rename(temp, dest)
            .await
            .map_err(|e| format!("rename: {e}"))?;
        process_file(app, dest, true).await
    }
    .await;

    match outcome {
        Ok(()) => {
            if backed_up {
                let _ = tokio::fs::remove_file(&prev).await;
            }
            Ok(())
        }
        // Python quirk: a hash failure inside process_file still counts as
        // imported (the file is in place; only the row is stale).
        Err(msg) if msg.starts_with("Failed to hash:") => {
            if backed_up {
                let _ = tokio::fs::remove_file(&prev).await;
            }
            Ok(())
        }
        Err(msg) => {
            // Restore the previous file; the old DB row was never touched.
            let _ = tokio::fs::remove_file(temp).await;
            if backed_up {
                let _ = tokio::fs::remove_file(dest).await;
                let _ = tokio::fs::rename(&prev, dest).await;
            }
            Err(msg)
        }
    }
}

// ── JSON (base64) upload ──────────────────────────────────────────────────────
// Browser-to-WSL multipart uploads are unreliable over the virtual network
// adapter, so the frontend can fall back to sending files as base64 JSON.

#[derive(Deserialize)]
struct UploadJsonBody {
    files: Vec<UploadJsonFile>,
}

#[derive(Deserialize)]
struct UploadJsonFile {
    name: String,
    data: String, // base64-encoded file contents
}

async fn upload_json(
    State(app): State<AppState>,
    AdminUser(_user): AdminUser,
    req: axum::extract::Request,
) -> AppResult<Json<Value>> {
    use base64::Engine;
    let max_size = effective_max_upload_size(&app).await;
    let mut imported: Vec<String> = Vec::new();

    // Buffer the body ourselves with a dynamic cap (base64 expands by 4/3,
    // plus a small JSON envelope) — axum's static 2 MB default would reject
    // any real audio file before the handler runs.
    let body_limit = (max_size as usize).saturating_mul(4) / 3 + 1024 * 1024;
    let raw = axum::body::to_bytes(req.into_body(), body_limit)
        .await
        .map_err(|_| {
            let limit_gb = max_size as f64 / (1024.0 * 1024.0 * 1024.0);
            AppError::PayloadTooLarge(format!("File too large (max {limit_gb:.1} GB)"))
        })?;
    let body: UploadJsonBody = serde_json::from_slice(&raw)
        .map_err(|e| AppError::BadRequest(format!("invalid JSON body: {e}")))?;

    // README contract: max_upload_size is the total per request.
    let mut total_size: i64 = 0;

    for f in body.files {
        let filename = f.name;
        let ext = FsPath::new(&filename)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();
        if !UPLOAD_EXTS.contains(&ext.as_str()) {
            continue;
        }
        let Some(base) = FsPath::new(&filename).file_name() else {
            continue;
        };

        let bytes = match base64::engine::general_purpose::STANDARD.decode(&f.data) {
            Ok(b) => b,
            Err(_) => {
                imported.push(format!("{filename}: error - invalid base64"));
                continue;
            }
        };

        if bytes.is_empty() {
            continue;
        }
        total_size += bytes.len() as i64;
        if total_size > max_size {
            let limit_gb = max_size as f64 / (1024.0 * 1024.0 * 1024.0);
            return Err(AppError::PayloadTooLarge(format!(
                "File too large (max {limit_gb:.1} GB)"
            )));
        }
        if !is_audio_content(&bytes) {
            imported.push(format!("{filename}: error - invalid audio file"));
            continue;
        }

        let dest = app.config.music_dir.join(base);
        let temp = dest.with_file_name(format!("{}.part", base.to_string_lossy()));

        if let Err(e) = tokio::fs::write(&temp, &bytes).await {
            imported.push(format!("{filename}: error - {e}"));
            continue;
        }

        if let Err(msg) = install_upload(&app, &dest, &temp).await {
            imported.push(format!("{filename}: error - {msg}"));
        } else {
            imported.push(filename);
        }
    }

    Ok(Json(json!({ "imported": imported })))
}

// ── Metadata edit ─────────────────────────────────────────────────────────────

#[derive(Deserialize, Default)]
struct MetadataBody {
    title: Option<String>,
    artist: Option<String>,
    album_artist: Option<String>,
    album: Option<String>,
    genre: Option<String>,
    year: Option<i64>,
    track_number: Option<i64>,
    disc_number: Option<i64>,
}

/// Python `admin_update_track_metadata` — dynamic UPDATE of provided fields
/// (field order matches Python's tuple: title, artist, album_artist, album,
/// genre, year, track_number, disc_number).
async fn update_metadata(
    State(app): State<AppState>,
    AdminUser(_user): AdminUser,
    Path(track_id): Path<i64>,
    Json(body): Json<MetadataBody>,
) -> AppResult<Json<Value>> {
    let exists: Option<(i64,)> = sqlx::query_as("SELECT id FROM tracks WHERE id = ?")
        .bind(track_id)
        .fetch_optional(&app.pool)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;
    if exists.is_none() {
        return Err(AppError::NotFound("Track not found".into()));
    }

    let mut assignments: Vec<String> = Vec::new();
    let mut values: Vec<Value> = Vec::new();
    let add_str =
        |name: &str, v: Option<String>, assignments: &mut Vec<String>, values: &mut Vec<Value>| {
            if let Some(v) = v {
                assignments.push(format!("{name} = ?"));
                values.push(Value::String(v));
            }
        };
    let add_int =
        |name: &str, v: Option<i64>, assignments: &mut Vec<String>, values: &mut Vec<Value>| {
            if let Some(v) = v {
                assignments.push(format!("{name} = ?"));
                values.push(json!(v));
            }
        };
    add_str("title", body.title, &mut assignments, &mut values);
    add_str("artist", body.artist, &mut assignments, &mut values);
    add_str(
        "album_artist",
        body.album_artist,
        &mut assignments,
        &mut values,
    );
    add_str("album", body.album, &mut assignments, &mut values);
    add_str("genre", body.genre, &mut assignments, &mut values);
    add_int("year", body.year, &mut assignments, &mut values);
    add_int(
        "track_number",
        body.track_number,
        &mut assignments,
        &mut values,
    );
    add_int(
        "disc_number",
        body.disc_number,
        &mut assignments,
        &mut values,
    );

    if assignments.is_empty() {
        return Err(AppError::BadRequest("No fields to update".into()));
    }
    let sql = format!("UPDATE tracks SET {} WHERE id = ?", assignments.join(", "));
    let mut query = sqlx::query(&sql);
    for v in &values {
        query = match v {
            Value::String(s) => query.bind(s.as_str()),
            Value::Number(n) => query.bind(n.as_i64().unwrap_or(0)),
            _ => query.bind(""),
        };
    }
    query
        .bind(track_id)
        .execute(&app.pool)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;
    Ok(Json(json!({ "ok": true, "updated": assignments })))
}

// ── Lyrics ops ────────────────────────────────────────────────────────────────

/// Python `_save_lyrics_to_track` — UPDATE row + write companion `.lrc`
/// (write failures are logged, not raised). `pub(crate)` — the user-facing
/// lyrics PUT reuses it so edits land in the sidecar too.
pub(crate) async fn save_lyrics_to_track(
    app: &AppState,
    track_id: i64,
    content: &str,
    file_path: &str,
) -> AppResult<()> {
    sqlx::query("UPDATE tracks SET lyrics = ? WHERE id = ?")
        .bind(content)
        .bind(track_id)
        .execute(&app.pool)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;
    let lrc_dest = FsPath::new(file_path).with_extension("lrc");
    if let Err(e) = std::fs::write(&lrc_dest, content) {
        tracing::warn!(
            "Could not write companion .lrc at {}: {}",
            lrc_dest.display(),
            e
        );
    }
    Ok(())
}

/// `.lrc` files are plain text lyric sheets — 1 MB is far beyond any real
/// one; the old code buffered `field.bytes()` with no cap at all.
const MAX_LYRICS_BYTES: usize = 1024 * 1024;

async fn upload_lyrics(
    State(app): State<AppState>,
    AdminUser(_user): AdminUser,
    Path(track_id): Path<i64>,
    mut multipart: Multipart,
) -> AppResult<Json<Value>> {
    let mut filename = String::new();
    let mut bytes: Vec<u8> = Vec::new();
    while let Some(mut field) = multipart
        .next_field()
        .await
        .map_err(|e| AppError::BadRequest(format!("multipart: {e}")))?
    {
        if field.name() == Some("file") {
            if let Some(name) = field.file_name() {
                filename = name.to_string();
            }
            while let Some(chunk) = field
                .chunk()
                .await
                .map_err(|e| AppError::BadRequest(format!("read file: {e}")))?
            {
                if bytes.len() + chunk.len() > MAX_LYRICS_BYTES {
                    return Err(AppError::PayloadTooLarge(
                        "Lyrics file too large (max 1 MB)".into(),
                    ));
                }
                bytes.extend_from_slice(&chunk);
            }
            break;
        }
    }
    if !filename.to_ascii_lowercase().ends_with(".lrc") {
        return Err(AppError::BadRequest("Only .lrc files are accepted".into()));
    }
    let row: Option<(String,)> = sqlx::query_as("SELECT file_path FROM tracks WHERE id = ?")
        .bind(track_id)
        .fetch_optional(&app.pool)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;
    let Some((file_path,)) = row else {
        return Err(AppError::NotFound("Track not found".into()));
    };
    let content = String::from_utf8_lossy(&bytes).into_owned();
    sqlx::query("UPDATE tracks SET lyrics = ? WHERE id = ?")
        .bind(&content)
        .bind(track_id)
        .execute(&app.pool)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;
    let lrc_dest = FsPath::new(&file_path).with_extension("lrc");
    if let Err(e) = std::fs::write(&lrc_dest, &content) {
        tracing::warn!(
            "Could not write companion .lrc at {}: {}",
            lrc_dest.display(),
            e
        );
    }
    Ok(Json(json!({ "ok": true, "lyrics": content })))
}

async fn delete_lyrics(
    State(app): State<AppState>,
    AdminUser(_user): AdminUser,
    Path(track_id): Path<i64>,
) -> AppResult<Json<Value>> {
    let row: Option<(String,)> = sqlx::query_as("SELECT file_path FROM tracks WHERE id = ?")
        .bind(track_id)
        .fetch_optional(&app.pool)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;
    let Some((file_path,)) = row else {
        return Err(AppError::NotFound("Track not found".into()));
    };
    sqlx::query("UPDATE tracks SET lyrics = NULL WHERE id = ?")
        .bind(track_id)
        .execute(&app.pool)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;
    let lrc_path = FsPath::new(&file_path).with_extension("lrc");
    if lrc_path.exists() {
        if let Err(e) = std::fs::remove_file(&lrc_path) {
            tracing::warn!(
                "Could not remove companion .lrc at {}: {}",
                lrc_path.display(),
                e
            );
        }
    }
    Ok(Json(json!({ "ok": true })))
}

async fn fetch_lyrics(
    State(app): State<AppState>,
    AdminUser(_user): AdminUser,
    Path(track_id): Path<i64>,
) -> AppResult<Json<Value>> {
    let row: Option<LyricsMetaRow> = sqlx::query_as(
        "SELECT artist, title, album, lyrics, file_path, duration FROM tracks WHERE id = ?",
    )
    .bind(track_id)
    .fetch_optional(&app.pool)
    .await
    .map_err(|e| AppError::Internal(e.into()))?;
    let Some((artist, title, album, _lyrics, file_path, duration)) = row else {
        return Err(AppError::NotFound("Track not found".into()));
    };
    let lyrics = fetch_from_lrclib(
        artist.as_deref().unwrap_or(""),
        title.as_deref().unwrap_or(""),
        album.as_deref().unwrap_or(""),
        duration,
    )
    .await
    .or_else(|| crate::services::lyrics::extract_embedded_lyrics(&file_path));
    if let Some(ref l) = lyrics {
        save_lyrics_to_track(&app, track_id, l, &file_path).await?;
    }
    Ok(Json(json!({ "ok": true, "lyrics": lyrics })))
}

#[derive(Deserialize, Default)]
struct ScanAllQuery {
    #[serde(default)]
    force: bool,
}

/// Phase 5: kick off the lyrics scan in the background.
///
/// The old handler looped over every track inline — the LRCLIB throttle
/// alone costs 300 ms per track, so a realistic library held the request
/// open until a proxy or the browser timed it out. Returns immediately with
/// the job's progress shape; poll [`lyrics_scan_status`] for the result.
async fn scan_all_lyrics(
    State(app): State<AppState>,
    AdminUser(_user): AdminUser,
    Query(q): Query<ScanAllQuery>,
) -> AppResult<Json<Value>> {
    let rows: Vec<LyricsMetaIdRow> = if q.force {
            sqlx::query_as(
                "SELECT id, artist, title, album, file_path, duration FROM tracks",
            )
            .fetch_all(&app.pool)
            .await
        } else {
            sqlx::query_as(
                "SELECT id, artist, title, album, file_path, duration FROM tracks WHERE lyrics IS NULL OR lyrics = ''",
            )
            .fetch_all(&app.pool)
            .await
        }
        .map_err(|e| AppError::Internal(e.into()))?;

    let total = rows.len() as i64;

    {
        let mut st = app.lyrics_scan.lock().await;
        if st.running {
            // A scan is already in flight — don't start a second one (both
            // would contend for the same LRCLIB throttle budget).
            return Ok(Json(json!({
                "status": "running",
                "already_running": true,
                "total": st.total,
                "scanned": st.scanned,
                "found": st.found,
                "errors": st.errors,
            })));
        }
        *st = LyricsScanStatus {
            running: total > 0,
            done: total == 0,
            total,
            ..Default::default()
        };
    }

    if total == 0 {
        // Nothing to fetch — report the final numbers straight away so the
        // UI and tests don't have to poll an already-finished job.
        return Ok(Json(
            json!({ "status": "done", "total": 0, "scanned": 0, "found": 0, "errors": 0 }),
        ));
    }

    let app = app.clone();
    tokio::spawn(async move {
        let mut scanned = 0i64;
        let mut found = 0i64;
        let mut errors = 0i64;
        for (id, artist, title, album, file_path, duration) in rows {
            scanned += 1;
            let lyrics = fetch_from_lrclib(
                artist.as_deref().unwrap_or(""),
                title.as_deref().unwrap_or(""),
                album.as_deref().unwrap_or(""),
                duration,
            )
            .await
            .or_else(|| crate::services::lyrics::extract_embedded_lyrics(&file_path));
            if let Some(l) = lyrics {
                // Python counts `_save_lyrics_to_track` exceptions as errors.
                match save_lyrics_to_track(&app, id, &l, &file_path).await {
                    Ok(()) => found += 1,
                    Err(_) => errors += 1,
                }
            }
            let mut st = app.lyrics_scan.lock().await;
            st.scanned = scanned;
            st.found = found;
            st.errors = errors;
        }
        let mut st = app.lyrics_scan.lock().await;
        st.running = false;
        st.done = true;
    });

    Ok(Json(json!({
        "status": "running",
        "total": total,
        "scanned": 0,
        "found": 0,
        "errors": 0,
    })))
}

/// Phase 5: progress endpoint polled by the admin UI while a scan runs.
async fn lyrics_scan_status(
    State(app): State<AppState>,
    AdminUser(_user): AdminUser,
) -> Json<Value> {
    let st = app.lyrics_scan.lock().await;
    Json(json!({
        "status": if st.running { "running" } else if st.done { "done" } else { "idle" },
        "running": st.running,
        "done": st.done,
        "total": st.total,
        "scanned": st.scanned,
        "found": st.found,
        "errors": st.errors,
    }))
}

// ── Listings ──────────────────────────────────────────────────────────────────

async fn list_albums(
    State(app): State<AppState>,
    AdminUser(_user): AdminUser,
) -> AppResult<Json<Value>> {
    // Phase 9: album grouping is featured-normalised (one "Korn ft. Ice
    // Cube" track no longer splits its album); the displayed artist is
    // MIN-picked so it stays deterministic inside the merged group.
    let sql = format!(
        r#"SELECT
           COALESCE(NULLIF(album,''), 'Unknown') as album,
           COALESCE(MIN(NULLIF(album_artist,'')), MIN(artist), 'Unknown') as artist,
           COUNT(*) as track_count,
           SUM(duration) as total_duration,
           MAX(has_cover) as has_cover
           FROM tracks
           GROUP BY album, {key}
           ORDER BY {key}, album"#,
        key = album_key_sql()
    );
    let rows: Vec<AlbumRow> = sqlx::query_as(&sql)
        .fetch_all(&app.pool)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;
    let out: Vec<Value> = rows
        .into_iter()
        .map(|(album, artist, track_count, total_duration, has_cover)| {
            json!({
                "album": album,
                "artist": artist,
                "track_count": track_count,
                "total_duration": total_duration,
                "has_cover": has_cover,
            })
        })
        .collect();
    Ok(Json(out.into()))
}

async fn list_artists(
    State(app): State<AppState>,
    AdminUser(_user): AdminUser,
) -> AppResult<Json<Value>> {
    let rows: Vec<(String, i64, i64, Option<f64>)> = sqlx::query_as(
        r#"SELECT
           COALESCE(NULLIF(album_artist,''), artist, 'Unknown') as artist,
           COUNT(*) as track_count,
           COUNT(DISTINCT album) as album_count,
           SUM(duration) as total_duration
           FROM tracks
           GROUP BY COALESCE(NULLIF(album_artist,''), artist)
           ORDER BY COALESCE(NULLIF(album_artist,''), artist)"#,
    )
    .fetch_all(&app.pool)
    .await
    .map_err(|e| AppError::Internal(e.into()))?;
    let out: Vec<Value> = rows
        .into_iter()
        .map(|(artist, track_count, album_count, total_duration)| {
            json!({
                "artist": artist,
                "track_count": track_count,
                "album_count": album_count,
                "total_duration": total_duration,
            })
        })
        .collect();
    Ok(Json(out.into()))
}

async fn album_tracks(
    State(app): State<AppState>,
    AdminUser(_user): AdminUser,
    Path(album_name): Path<String>,
) -> AppResult<Json<Value>> {
    let rows: Vec<AlbumTracksRow> = sqlx::query_as(
        r#"SELECT id, title, artist, album, duration, track_number, has_cover
               FROM tracks WHERE album = ?
               ORDER BY track_number, title"#,
    )
    .bind(&album_name)
    .fetch_all(&app.pool)
    .await
    .map_err(|e| AppError::Internal(e.into()))?;
    let out: Vec<Value> = rows
        .into_iter()
        .map(
            |(id, title, artist, album, duration, track_number, has_cover)| {
                json!({
                    "id": id,
                    "title": title,
                    "artist": artist,
                    "album": album,
                    "duration": duration,
                    "track_number": track_number,
                    "has_cover": has_cover,
                })
            },
        )
        .collect();
    Ok(Json(out.into()))
}

// ── Covers / delete ───────────────────────────────────────────────────────────

async fn re_extract_covers(
    State(app): State<AppState>,
    AdminUser(_user): AdminUser,
) -> AppResult<Json<Value>> {
    let rows: Vec<(i64, String)> =
        sqlx::query_as("SELECT id, file_path FROM tracks WHERE has_cover = 0")
            .fetch_all(&app.pool)
            .await
            .map_err(|e| AppError::Internal(e.into()))?;
    let mut processed = 0;
    let mut errors = 0;
    for (tid, fp) in &rows {
        let path = FsPath::new(fp);
        if !path.exists() {
            errors += 1;
            continue;
        }
        if let Some(metadata) = extract_metadata(path) {
            if let Some(cover_data) = &metadata.cover_data {
                if let Ok(cover_hash) = save_cover(&app.config.covers_dir, cover_data) {
                    sqlx::query("UPDATE tracks SET has_cover = 1, cover_hash = ? WHERE id = ?")
                        .bind(&cover_hash)
                        .bind(tid)
                        .execute(&app.pool)
                        .await
                        .map_err(|e| AppError::Internal(e.into()))?;
                    processed += 1;
                }
            }
        }
    }
    Ok(Json(json!({
        "processed": processed,
        "errors": errors,
        "total_checked": rows.len(),
    })))
}

async fn delete_track(
    State(app): State<AppState>,
    AdminUser(_user): AdminUser,
    Path(track_id): Path<i64>,
) -> AppResult<Json<Value>> {
    let row: Option<(Option<String>, Option<String>)> =
        sqlx::query_as("SELECT file_path, cover_hash FROM tracks WHERE id = ?")
            .bind(track_id)
            .fetch_optional(&app.pool)
            .await
            .map_err(|e| AppError::Internal(e.into()))?;
    let Some((fp, cover_hash)) = row else {
        return Err(AppError::NotFound("Track not found".into()));
    };
    let mut tx = app
        .pool
        .begin()
        .await
        .map_err(|e| AppError::Internal(e.into()))?;
    for stmt in [
        "DELETE FROM playlist_tracks WHERE track_id = ?",
        "DELETE FROM favorites WHERE track_id = ?",
        "DELETE FROM tracks WHERE id = ?",
    ] {
        sqlx::query(stmt)
            .bind(track_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| AppError::Internal(e.into()))?;
    }
    tx.commit()
        .await
        .map_err(|e| AppError::Internal(e.into()))?;

    // Phase 4: containment check — `file_path` is DB content (stale after
    // renames, or hostile via imports); only unlink files that resolve
    // inside the music dir.
    if let Some(path) = fp.filter(|p| !p.is_empty()) {
        if let Err(e) = delete_inside_music_dir(&app.config.music_dir, &path) {
            tracing::warn!(error = %e, path = %path, "track file not deleted");
        }
    }
    // Python removes legacy id-named covers (current covers are hash-named).
    for ext in ["jpg", "png", "webp"] {
        let p = app.config.covers_dir.join(format!("{track_id}.{ext}"));
        if p.exists() {
            let _ = std::fs::remove_file(&p);
        }
    }
    // Phase 4: garbage-collect the hash-named cover once no other track
    // references it (identical files share one cover file).
    if let Some(ch) = cover_hash.filter(|s| !s.is_empty()) {
        let refs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tracks WHERE cover_hash = ?")
            .bind(&ch)
            .fetch_one(&app.pool)
            .await
            .unwrap_or(1); // on error keep the cover (conservative)
        if refs == 0 {
            for ext in ["jpg", "png", "webp"] {
                let p = app.config.covers_dir.join(format!("{ch}.{ext}"));
                if let Err(e) = std::fs::remove_file(&p) {
                    if e.kind() != std::io::ErrorKind::NotFound {
                        tracing::warn!(error = %e, path = %p.display(), "stale cover not removed");
                    }
                }
            }
        }
    }
    Ok(Json(json!({ "deleted": track_id })))
}

/// Phase 4: unlink `file_path` only when it resolves inside `music_dir`
/// (canonicalized, so `..`/symlink escapes are caught as well).
fn delete_inside_music_dir(music_dir: &FsPath, file_path: &str) -> std::io::Result<()> {
    let Ok(canon_file) = FsPath::new(file_path).canonicalize() else {
        return Ok(()); // already gone — nothing to delete
    };
    let canon_dir = music_dir.canonicalize()?;
    if !canon_file.starts_with(&canon_dir) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "refusing to delete a file outside the music dir",
        ));
    }
    std::fs::remove_file(&canon_file)
}
