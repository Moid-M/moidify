//! Music library scanner — port of Python `scanner.py`.
//!
//! * metadata via **lofty** (Python: mutagen)
//! * filesystem watcher via **notify** (Python: watchdog)
//! * `file_hash`, cover dedup, `.lrc` sidecars, full/clean scan, rescan
//!   scheduler — byte-compatible with the Python behaviour, including its
//!   quirks (e.g. a pre-existing track skips re-extraction unless `force`).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use chrono::Local;
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::tag::{Accessor, ItemKey, Tag};
use notify::event::{ModifyKind, RenameMode};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::state::AppState;

pub const AUDIO_EXTENSIONS: [&str; 8] = ["mp3", "flac", "ogg", "m4a", "wav", "wma", "aac", "opus"];
const MAX_ERRORS: usize = 100;

// ── Status ────────────────────────────────────────────────────────────────────

#[derive(Default)]
pub struct ScanStatus {
    pub last_scan: Option<String>,
    pub files_found: i64,
    pub files_imported: i64,
    pub errors: Vec<String>,
}

/// Shared scan state (Python: `SCAN_STATUS` + `_SCAN_RUNNING` globals).
pub struct Scanner {
    pub status: tokio::sync::Mutex<ScanStatus>,
    pub running: AtomicBool,
    /// Keeps the notify watcher alive for the lifetime of this state.
    watcher: std::sync::Mutex<Option<RecommendedWatcher>>,
}

impl Scanner {
    pub fn new() -> Self {
        Self {
            status: tokio::sync::Mutex::new(ScanStatus::default()),
            running: AtomicBool::new(false),
            watcher: std::sync::Mutex::new(None),
        }
    }

    /// Python `get_scan_status()`.
    pub async fn status_json(&self) -> Value {
        let st = self.status.lock().await;
        json!({
            "running": self.running.load(Ordering::SeqCst),
            "last_scan": st.last_scan,
            "files_found": st.files_found,
            "files_imported": st.files_imported,
            "errors": st.errors,
        })
    }
}

impl Default for Scanner {
    fn default() -> Self {
        Self::new()
    }
}

pub(crate) fn push_error(st: &mut ScanStatus, msg: String) {
    st.errors.push(msg);
    if st.errors.len() > MAX_ERRORS {
        let len = st.errors.len();
        st.errors.drain(..len - MAX_ERRORS);
    }
}

fn now_str() -> String {
    Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

/// Reset `running` even on early return / panic (Python `finally`).
struct RunningGuard<'a>(&'a AtomicBool);

impl Drop for RunningGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

// ── Metadata extraction ──────────────────────────────────────────────────────

pub struct Metadata {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album_artist: Option<String>,
    pub album: Option<String>,
    pub track_number: Option<i64>,
    pub disc_number: Option<i64>,
    pub genre: Option<String>,
    pub year: Option<i64>,
    pub duration: Option<i64>,
    pub cover_data: Option<Vec<u8>>,
    pub lyrics: Option<String>,
}

fn clean(v: Option<impl AsRef<str>>) -> Option<String> {
    v.map(|s| s.as_ref().trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Python: `int(tn.split('/')[0])` for TRCK/TPOS-style values.
fn parse_int_frac(v: Option<&str>) -> Option<i64> {
    let v = v?;
    let first = v.split('/').next().unwrap_or("");
    first.trim().parse::<i64>().ok()
}

/// Python: `re.search(r'\b(\d{4})\b', str(year))`.
fn parse_year(v: &str) -> Option<i64> {
    use std::sync::OnceLock;
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"\b(\d{4})\b").expect("valid regex"));
    re.captures(v)
        .and_then(|c| c.get(1))
        .and_then(|m| m.as_str().parse::<i64>().ok())
}

/// Lyrics: Python reads USLT (MP3), `lyrics`/`unsyncedlyrics` (FLAC/OGG),
/// `©lyr` (MP4). lofty maps all of these to `Lyrics`/`UnsyncLyrics`.
fn extract_lyrics(tag: &Tag) -> Option<String> {
    tag.get_string(ItemKey::Lyrics)
        .or_else(|| tag.get_string(ItemKey::UnsyncLyrics))
        .map(str::to_string)
}

/// Python `extract_metadata()` — `None` means the file couldn't be parsed at
/// all (mutagen `File()` returned None / raised), which triggers the caller's
/// "Unknown" fallback dict.
pub fn extract_metadata(path: &Path) -> Option<Metadata> {
    let tagged = lofty::read_from_path(path).ok()?;
    let duration = tagged.properties().duration().as_secs() as i64;

    let mut info = Metadata {
        title: None,
        artist: None,
        album_artist: None,
        album: None,
        track_number: None,
        disc_number: None,
        genre: None,
        year: None,
        duration: Some(duration),
        cover_data: None,
        lyrics: None,
    };

    let tag = tagged.primary_tag().or_else(|| tagged.first_tag());
    if let Some(tag) = tag {
        info.title = clean(tag.title());
        info.artist = clean(tag.artist());
        info.album = clean(tag.album());
        info.album_artist = clean(tag.get_string(ItemKey::AlbumArtist));
        info.track_number = parse_int_frac(tag.get_string(ItemKey::TrackNumber));
        info.disc_number = parse_int_frac(tag.get_string(ItemKey::DiscNumber));
        info.genre = clean(tag.genre());
        // Python reads TDRC (MP3) / date (FLAC/OGG) / ©day (MP4).
        info.year = tag
            .get_string(ItemKey::RecordingDate)
            .or_else(|| tag.get_string(ItemKey::Year))
            .or_else(|| tag.get_string(ItemKey::ReleaseDate))
            .or_else(|| tag.get_string(ItemKey::OriginalReleaseDate))
            .and_then(parse_year);
        info.lyrics = extract_lyrics(tag).and_then(|l| clean(Some(&l)));
        info.cover_data = tag.pictures().first().map(|p| p.data().to_vec());
    }

    // Python: title falls back to the file stem when empty.
    if info.title.is_none() {
        info.title = path
            .file_stem()
            .and_then(|s| s.to_str())
            .map(str::to_string);
    }

    // Companion .lrc sidecar (only reached when the file parsed — Python
    // reads it before returning, but not on the parse-failure path).
    if info.lyrics.is_none() {
        let lrc = path.with_extension("lrc");
        if lrc.is_file() {
            // Python: read_text(encoding="utf-8", errors="replace")
            info.lyrics = std::fs::read(&lrc)
                .ok()
                .map(|b| String::from_utf8_lossy(&b).into_owned());
        }
    }

    Some(info)
}

/// Fallback when `extract_metadata` returns None (Python's inline dict).
fn fallback_metadata(path: &Path) -> Metadata {
    Metadata {
        title: path
            .file_stem()
            .and_then(|s| s.to_str())
            .map(str::to_string),
        artist: Some("Unknown".to_string()),
        album_artist: None,
        album: Some("Unknown".to_string()),
        track_number: None,
        disc_number: None,
        genre: None,
        year: None,
        duration: Some(0),
        cover_data: None,
        lyrics: None,
    }
}

// ── File hash / covers ───────────────────────────────────────────────────────

/// Python `get_file_hash()`: SHA-256 over (first 64 KiB + last 64 KiB for
/// files > 128 KiB, otherwise the whole file) followed by the decimal size.
pub fn get_file_hash(path: &Path) -> std::io::Result<String> {
    use std::io::{Read, Seek, SeekFrom};

    let mut file = std::fs::File::open(path)?;
    let size = file.metadata()?.len();
    let mut hasher = Sha256::new();
    if size > 131_072 {
        let mut buf = [0u8; 65_536];
        file.read_exact(&mut buf)?;
        hasher.update(buf);
        file.seek(SeekFrom::End(-65_536))?;
        file.read_exact(&mut buf)?;
        hasher.update(buf);
    } else {
        let mut data = Vec::new();
        file.read_to_end(&mut data)?;
        hasher.update(&data);
    }
    hasher.update(size.to_string().as_bytes());
    Ok(hex::encode(hasher.finalize()))
}

/// Python `_save_cover()` — sniff the container, dedupe by content hash.
pub fn save_cover(covers_dir: &Path, data: &[u8]) -> std::io::Result<String> {
    let ext = if data.starts_with(b"\x89PNG") {
        ".png"
    } else if data.starts_with(b"\xff\xd8") {
        ".jpg"
    } else if data.len() >= 12 && &data[0..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        ".webp"
    } else {
        ".jpg"
    };
    let full = hex::encode(Sha256::digest(data));
    let cover_hash = &full[..16];
    let cover_path = covers_dir.join(format!("{cover_hash}{ext}"));
    if !cover_path.exists() {
        std::fs::write(&cover_path, data)?;
    }
    Ok(cover_hash.to_string())
}

// ── process_file ─────────────────────────────────────────────────────────────

pub fn is_audio(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| AUDIO_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// Python `process_file()` — `Err(msg)` means the message must be appended to
/// `SCAN_STATUS["errors"]` (Python appends inside the function).
pub async fn process_file(app: &AppState, path: &Path, force: bool) -> Result<(), String> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("unknown")
        .to_string();
    if !is_audio(path) {
        return Ok(());
    }
    let path_str = path.to_string_lossy().to_string();

    let existing: Option<(i64,)> = sqlx::query_as("SELECT id FROM tracks WHERE file_path = ?")
        .bind(&path_str)
        .fetch_optional(&app.pool)
        .await
        .map_err(|e| format!("Error processing: {name}: {e}"))?;
    if existing.is_some() && !force {
        return Ok(());
    }

    // Heavy lifting (lofty metadata parse, hashing, cover save) goes through
    // spawn_blocking so we don't stall the tokio worker thread — large files
    // or slow containers (e.g. mp4) previously blocked the runtime and made
    // uploads appear to hang / drop the connection.
    let path_owned = path.to_path_buf();
    let covers_dir = app.config.covers_dir.clone();
    let (metadata, file_hash, cover_hash, has_cover) = tokio::task::spawn_blocking(
        move || -> Result<(Metadata, String, Option<String>, i64), String> {
            let metadata =
                extract_metadata(&path_owned).unwrap_or_else(|| fallback_metadata(&path_owned));
            let file_hash = get_file_hash(&path_owned)
                .map_err(|_| format!("Failed to hash: {}", path_owned.display()))?;
            let has_cover = metadata.cover_data.is_some() as i64;
            let cover_hash = match &metadata.cover_data {
                Some(data) => Some(
                    save_cover(&covers_dir, data).map_err(|e| format!("Error processing: {e}"))?,
                ),
                None => None,
            };
            Ok((metadata, file_hash, cover_hash, has_cover))
        },
    )
    .await
    .map_err(|e| format!("Error processing: {name}: {e}"))??;

    let result = if existing.is_some() && force {
        sqlx::query(
            r#"UPDATE tracks SET
               file_hash=?, title=?, artist=?, album_artist=?, album=?, track_number=?,
               disc_number=?, genre=?, year=?, duration=?, has_cover=?, lyrics=?, cover_hash=?
               WHERE file_path=?"#,
        )
        .bind(&file_hash)
        .bind(&metadata.title)
        .bind(&metadata.artist)
        .bind(&metadata.album_artist)
        .bind(&metadata.album)
        .bind(metadata.track_number)
        .bind(metadata.disc_number)
        .bind(&metadata.genre)
        .bind(metadata.year)
        .bind(metadata.duration)
        .bind(has_cover)
        .bind(&metadata.lyrics)
        .bind(&cover_hash)
        .bind(&path_str)
        .execute(&app.pool)
        .await
    } else {
        sqlx::query(
            r#"INSERT OR IGNORE INTO tracks
               (file_path, file_hash, title, artist, album_artist, album, track_number,
                disc_number, genre, year, duration, has_cover, lyrics, cover_hash)
               VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"#,
        )
        .bind(&path_str)
        .bind(&file_hash)
        .bind(&metadata.title)
        .bind(&metadata.artist)
        .bind(&metadata.album_artist)
        .bind(&metadata.album)
        .bind(metadata.track_number)
        .bind(metadata.disc_number)
        .bind(&metadata.genre)
        .bind(metadata.year)
        .bind(metadata.duration)
        .bind(has_cover)
        .bind(&metadata.lyrics)
        .bind(&cover_hash)
        .execute(&app.pool)
        .await
    };

    match result {
        Ok(_) => Ok(()),
        Err(e) => Err(format!("Error processing: {name}: {e}")),
    }
}

// ── scan_existing ────────────────────────────────────────────────────────────

fn collect_audio_files(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            collect_audio_files(&path, out)?;
        } else if is_audio(&path) {
            out.push(path);
        }
    }
    Ok(())
}

/// Python `scan_existing(clean=False)` — synchronous scan, guarded so a
/// second call while running is a no-op.
pub async fn scan_existing(app: &AppState, clean: bool) {
    if app.scanner.running.swap(true, Ordering::SeqCst) {
        return;
    }
    let _guard = RunningGuard(&app.scanner.running);

    if !app.config.music_dir.exists() {
        let mut st = app.scanner.status.lock().await;
        st.last_scan = Some(now_str());
        push_error(&mut st, "Music directory does not exist".to_string());
        return;
    }

    {
        let mut st = app.scanner.status.lock().await;
        st.errors.clear();
        st.files_found = 0;
        st.files_imported = 0;
    }

    if clean {
        // Phase 4: all-or-nothing wipe — DELETE failures used to be
        // swallowed (`let _ =`), leaving a half-wiped database. Artist
        // images (`artist_*`) live in covers_dir too and are NOT re-created
        // by the rescan; Python wiped them blindly — keep them.
        let wipe = async {
            let mut tx = app.pool.begin().await.map_err(|e| e.to_string())?;
            for stmt in [
                "DELETE FROM playlist_tracks",
                "DELETE FROM favorites",
                "DELETE FROM tracks",
            ] {
                sqlx::query(stmt)
                    .execute(&mut *tx)
                    .await
                    .map_err(|e| e.to_string())?;
            }
            tx.commit().await.map_err(|e| e.to_string())
        };
        if let Err(e) = wipe.await {
            let mut st = app.scanner.status.lock().await;
            push_error(&mut st, format!("Clean rescan aborted: {e}"));
            st.last_scan = Some(now_str());
            return;
        }
        if let Ok(rd) = std::fs::read_dir(&app.config.covers_dir) {
            for entry in rd.flatten() {
                if entry.file_name().to_string_lossy().starts_with("artist_") {
                    continue;
                }
                if let Err(e) = std::fs::remove_file(entry.path()) {
                    tracing::warn!(
                        error = %e,
                        path = %entry.path().display(),
                        "cover cleanup failed"
                    );
                }
            }
        }
    }

    let mut files = Vec::new();
    if let Err(e) = collect_audio_files(&app.config.music_dir, &mut files) {
        let mut st = app.scanner.status.lock().await;
        push_error(&mut st, format!("Scan error: {e}"));
    }

    for file in files {
        {
            let mut st = app.scanner.status.lock().await;
            st.files_found += 1;
        }
        let was = {
            let st = app.scanner.status.lock().await;
            st.errors.len()
        };
        if let Err(msg) = process_file(app, &file, clean).await {
            let mut st = app.scanner.status.lock().await;
            push_error(&mut st, msg);
        }
        let mut st = app.scanner.status.lock().await;
        if st.errors.len() == was {
            st.files_imported += 1;
        }
        // Python commits every 50 files; sqlx autocommits per statement.
    }

    let mut st = app.scanner.status.lock().await;
    st.last_scan = Some(now_str());
}

// ── Rescan schedule ──────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Schedule {
    /// Python `ScheduleBody.interval_hours: float`.
    #[serde(default)]
    pub interval_hours: f64,
    #[serde(default)]
    pub last_scan: Option<String>,
}

/// Python `SCHEDULE_FILE = BASE_DIR / "data" / "rescan_schedule.json"` —
/// kept next to the DB (default layout is identical: `data/`).
pub fn schedule_path(app: &AppState) -> PathBuf {
    app.config
        .db_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("rescan_schedule.json")
}

pub fn load_schedule(path: &Path) -> Schedule {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_schedule(path: &Path, schedule: &Schedule) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, serde_json::to_string(schedule).expect("serializable"))
}

/// Python `start_rescan_scheduler()` — one loop per process; re-reads the
/// schedule file every cycle so endpoint edits take effect.
///
/// Phase 4: Python slept the whole `interval * 3600` in one shot, which
/// (a) truncated sub-second intervals to `sleep(0)` → busy loop and
/// (b) slept through schedule edits until the old interval elapsed. This
/// loop ticks at most every 60 s, recomputes "due" from `last_scan` each
/// tick, and floors the tick at 1 s.
pub fn spawn_rescan_scheduler(app: AppState) {
    tokio::spawn(async move {
        let path = schedule_path(&app);
        loop {
            let mut schedule = load_schedule(&path);
            if schedule.interval_hours <= 0.0 {
                tokio::time::sleep(Duration::from_secs(60)).await;
                continue;
            }
            let mut interval_secs = schedule.interval_hours * 3600.0;
            if schedule_due(&schedule, interval_secs) {
                scan_existing(&app, false).await;
                // Re-read: the schedule endpoint may have edited the file
                // while we were scanning.
                schedule = load_schedule(&path);
                interval_secs = schedule.interval_hours * 3600.0;
                schedule.last_scan = Some(now_str());
                if let Err(e) = save_schedule(&path, &schedule) {
                    tracing::warn!(error = %e, "failed to persist rescan schedule");
                }
            }
            tokio::time::sleep(Duration::from_secs_f64(schedule_tick_secs(interval_secs))).await;
        }
    });
}

/// `last_scan + interval <= now`; missing/unparsable `last_scan` → due
/// (a fresh schedule scans immediately, like Python).
fn schedule_due(schedule: &Schedule, interval_secs: f64) -> bool {
    let Some(last) = schedule.last_scan.as_deref() else {
        return true;
    };
    chrono::NaiveDateTime::parse_from_str(last, "%Y-%m-%d %H:%M:%S")
        .ok()
        .map(|t| {
            let elapsed = Local::now()
                .naive_local()
                .signed_duration_since(t)
                .num_milliseconds() as f64
                / 1000.0;
            elapsed >= interval_secs
        })
        .unwrap_or(true)
}

/// Sleep between scheduler ticks: (0, 60] s — sub-second intervals floor at
/// 1 s (the old `as u64` truncation turned them into a busy loop), long
/// intervals cap at 60 s so schedule edits are picked up quickly.
fn schedule_tick_secs(interval_secs: f64) -> f64 {
    if interval_secs > 0.0 {
        interval_secs.clamp(1.0, 60.0)
    } else {
        60.0
    }
}

// ── Watcher (Python: watchdog Observer) ──────────────────────────────────────

/// Find the audio sibling of a `.lrc` file (Python `with_suffix` chain).
fn lrc_audio_sibling(lrc: &Path) -> Option<PathBuf> {
    let base = lrc.with_extension("");
    for ext in AUDIO_EXTENSIONS {
        let candidate = base.with_extension(ext);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Attach a `.lrc` sidecar to its audio track (Phase 4). Imports the track
/// first if it isn't tracked yet, then overwrites `lyrics` from the sidecar:
/// Python's `process_file(force=false)` returned early for existing tracks,
/// so a sidecar dropped next to an already-scanned file was silently dropped.
async fn attach_sidecar_lyrics(app: &AppState, lrc: &Path, audio: &Path) -> Result<(), String> {
    // Import first if unknown — extract_metadata() already reads the sidecar
    // on import; this is a no-op for existing rows.
    process_file(app, audio, false).await?;
    let lyrics = std::fs::read_to_string(lrc)
        .map_err(|e| format!("Error reading {}: {e}", lrc.display()))?;
    if lyrics.trim().is_empty() {
        return Ok(());
    }
    let path_str = audio.to_string_lossy().to_string();
    sqlx::query("UPDATE tracks SET lyrics = ? WHERE file_path = ?")
        .bind(&lyrics)
        .bind(&path_str)
        .execute(&app.pool)
        .await
        .map_err(|e| format!("Error attaching lyrics for {}: {e}", audio.display()))?;
    Ok(())
}

/// Phase 4: poll `path` until (len, mtime) is unchanged across two samples.
/// Returns `false` when the file is still growing after `max_polls` — the
/// caller must not hash it yet. Metadata errors (file vanished) return `true`
/// so `process_file` reports the accurate failure instead.
async fn wait_until_stable(path: &Path, max_polls: u32, poll: Duration) -> bool {
    let mut prev: Option<(u64, Option<std::time::SystemTime>)> = None;
    for _ in 0..max_polls {
        tokio::time::sleep(poll).await;
        let Ok(meta) = std::fs::metadata(path) else {
            return true;
        };
        let cur = (meta.len(), meta.modified().ok());
        if prev == Some(cur) {
            return true;
        }
        prev = Some(cur);
    }
    false
}

async fn on_create(app: &AppState, path: PathBuf) {
    if path.is_dir() {
        return;
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();

    if ext == "lrc" {
        // Python: sleep 1s, then re-process the sibling audio. Phase 4:
        // process_file() no-ops for already-imported tracks (force=false),
        // so a sidecar dropped next to an already-scanned file silently
        // never reached the DB — attach the lyrics directly instead.
        if let Some(audio) = lrc_audio_sibling(&path) {
            let app = app.clone();
            let lrc = path;
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(1)).await;
                if let Err(msg) = attach_sidecar_lyrics(&app, &lrc, &audio).await {
                    let mut st = app.scanner.status.lock().await;
                    push_error(&mut st, msg);
                }
            });
        }
        return;
    }
    if !is_audio(&path) {
        return;
    }

    // Python sleeps 2s to let the writer finish before hashing. Phase 4:
    // slow copies can still be mid-write after that — hashing a partial
    // file would store wrong metadata that a later plain rescan would NOT
    // fix (existing rows are skipped unless force). Wait until size+mtime
    // are stable across two samples (bounded at 5 × 2s); otherwise skip
    // with a visible error — a rescan picks the file up once finished.
    let app = app.clone();
    tokio::spawn(async move {
        if !wait_until_stable(&path, 5, Duration::from_secs(2)).await {
            let mut st = app.scanner.status.lock().await;
            push_error(
                &mut st,
                format!("Skipped {} — file still being written", path.display()),
            );
            return;
        }
        {
            let mut st = app.scanner.status.lock().await;
            st.files_found += 1;
        }
        let was = {
            let st = app.scanner.status.lock().await;
            st.errors.len()
        };
        if let Err(msg) = process_file(&app, &path, false).await {
            let mut st = app.scanner.status.lock().await;
            push_error(&mut st, msg);
        }
        let mut st = app.scanner.status.lock().await;
        if st.errors.len() == was {
            st.files_imported += 1;
        }
        st.last_scan = Some(now_str());
    });
}

async fn on_remove(app: &AppState, path: &Path) {
    if !is_audio(path) {
        return;
    }
    let path_str = path.to_string_lossy().to_string();
    let _ = sqlx::query("DELETE FROM tracks WHERE file_path = ?")
        .bind(path_str)
        .execute(&app.pool)
        .await;
}

/// Python `MusicFileHandler` — ignore events while a full scan is running.
async fn handle_event(app: &AppState, event: Event) {
    if app.scanner.running.load(Ordering::SeqCst) {
        return;
    }
    match event.kind {
        EventKind::Create(_) => {
            for path in event.paths {
                on_create(app, path).await;
            }
        }
        EventKind::Remove(_) => {
            for path in event.paths {
                on_remove(app, &path).await;
            }
        }
        EventKind::Modify(ModifyKind::Name(mode)) => {
            let paths = event.paths;
            let (src, dst) = match mode {
                RenameMode::From => (paths.first().cloned(), None),
                RenameMode::To => (None, paths.first().cloned()),
                _ => (paths.first().cloned(), paths.get(1).cloned()),
            };
            if let Some(src) = src {
                // Renamed away: drop the old row (or re-process a moved .lrc).
                if src
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.eq_ignore_ascii_case("lrc"))
                    == Some(true)
                {
                    if let Some(audio) = lrc_audio_sibling(&src) {
                        let _ = process_file(app, &audio, false).await;
                    }
                } else {
                    on_remove(app, &src).await;
                }
            }
            if let Some(dst) = dst {
                on_create(app, dst).await;
            }
        }
        _ => {}
    }
}

/// Python `start_watcher()` — recursive watch on the music dir.
///
/// Phase 4: when the music dir doesn't exist yet, keep waiting for it
/// (poll every 30 s) instead of silently never watching — and run a scan
/// once it shows up so files that appeared in the meantime are imported.
pub fn spawn_watcher(app: &AppState) -> notify::Result<()> {
    if !app.config.music_dir.exists() {
        tracing::warn!(
            path = %app.config.music_dir.display(),
            "music directory missing — waiting for it before starting the file watcher"
        );
        let app = app.clone();
        tokio::spawn(async move {
            while !app.config.music_dir.exists() {
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
            match start_watcher(&app) {
                Ok(()) => {
                    tracing::info!("music directory appeared — file watcher started");
                    scan_existing(&app, false).await;
                }
                Err(e) => tracing::warn!(error = %e, "failed to start file watcher"),
            }
        });
        return Ok(());
    }
    start_watcher(app)
}

fn start_watcher(app: &AppState) -> notify::Result<()> {
    let runtime = tokio::runtime::Handle::current();
    let watched = app.clone();
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<Event>| {
        let Ok(event) = res else { return };
        let app = watched.clone();
        let runtime = runtime.clone();
        runtime.spawn(async move {
            handle_event(&app, event).await;
        });
    })?;
    watcher.watch(&app.config.music_dir, RecursiveMode::Recursive)?;
    *app.scanner
        .watcher
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(watcher);
    Ok(())
}

// ── Startup (Python: server.py lifespan) ─────────────────────────────────────

/// Initial background scan + watcher + rescan scheduler.
pub fn spawn_startup(app: AppState) {
    let for_scan = app.clone();
    tokio::spawn(async move {
        scan_existing(&for_scan, false).await;
    });
    if let Err(e) = spawn_watcher(&app) {
        tracing::warn!(error = %e, "failed to start file watcher");
    }
    spawn_rescan_scheduler(app);
}

// ── Unit tests ───────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedule_due_uses_last_scan() {
        let fresh = Schedule {
            interval_hours: 8.0,
            last_scan: None,
        };
        assert!(schedule_due(&fresh, 8.0 * 3600.0), "fresh schedule is due");

        let just_scanned = Schedule {
            last_scan: Some(now_str()),
            ..fresh.clone()
        };
        assert!(
            !schedule_due(&just_scanned, 8.0 * 3600.0),
            "scanned moments ago → not due"
        );

        let stale = Schedule {
            last_scan: Some("2020-01-01 00:00:00".into()),
            ..fresh.clone()
        };
        assert!(schedule_due(&stale, 60.0), "stale last_scan → due");

        let garbage = Schedule {
            last_scan: Some("not a date".into()),
            ..fresh
        };
        assert!(schedule_due(&garbage, 60.0), "unparsable → due");
    }

    #[test]
    fn schedule_tick_never_truncates_to_zero() {
        // Sub-second intervals used to become sleep(0) → busy loop.
        assert_eq!(schedule_tick_secs(0.36), 1.0);
        assert_eq!(schedule_tick_secs(1.0), 1.0);
        // Long intervals cap at 60 s so schedule edits are picked up fast.
        assert_eq!(schedule_tick_secs(300.0), 60.0);
        assert_eq!(schedule_tick_secs(8.0 * 3600.0), 60.0);
        // Non-positive / non-finite → idle tick.
        assert_eq!(schedule_tick_secs(0.0), 60.0);
        assert_eq!(schedule_tick_secs(-5.0), 60.0);
        assert_eq!(schedule_tick_secs(f64::NAN), 60.0);
    }

    #[test]
    fn parse_int_frac_variants() {
        assert_eq!(parse_int_frac(Some("3/12")), Some(3));
        assert_eq!(parse_int_frac(Some("3")), Some(3));
        assert_eq!(parse_int_frac(Some(" 7 ")), Some(7));
        assert_eq!(parse_int_frac(Some("abc")), None);
        assert_eq!(parse_int_frac(Some("3.0")), None);
        assert_eq!(parse_int_frac(Some("")), None);
        assert_eq!(parse_int_frac(None), None);
    }

    #[test]
    fn parse_year_variants() {
        assert_eq!(parse_year("2019"), Some(2019));
        assert_eq!(parse_year("2019-05-01"), Some(2019));
        assert_eq!(parse_year("May 12, 2005"), Some(2005));
        assert_eq!(parse_year("no year"), None);
        // Python \b(\d{4})\b does not match inside a longer digit run.
        assert_eq!(parse_year("12019"), None);
    }

    #[test]
    fn is_audio_extensions() {
        assert!(is_audio(Path::new("/x/song.MP3")));
        assert!(is_audio(Path::new("/x/song.flac")));
        assert!(!is_audio(Path::new("/x/cover.jpg")));
        assert!(!is_audio(Path::new("/x/notes.txt")));
    }

    #[test]
    fn push_error_caps_at_100() {
        let mut st = ScanStatus::default();
        for i in 0..150 {
            push_error(&mut st, format!("err {i}"));
        }
        assert_eq!(st.errors.len(), MAX_ERRORS);
        assert_eq!(st.errors.first().unwrap(), "err 50");
        assert_eq!(st.errors.last().unwrap(), "err 149");
    }

    #[test]
    fn schedule_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rescan_schedule.json");
        // Missing file → Python default.
        let s = load_schedule(&path);
        assert_eq!(s.interval_hours, 0.0);
        assert!(s.last_scan.is_none());

        let s = Schedule {
            interval_hours: 8.0,
            last_scan: Some("2026-01-01 00:00:00".into()),
        };
        save_schedule(&path, &s).unwrap();
        let back = load_schedule(&path);
        assert_eq!(back.interval_hours, 8.0);
        assert_eq!(back.last_scan.as_deref(), Some("2026-01-01 00:00:00"));

        // Corrupt file → default (Python swallows JSON errors).
        std::fs::write(&path, "{not json").unwrap();
        let s = load_schedule(&path);
        assert_eq!(s.interval_hours, 0.0);
    }
}
