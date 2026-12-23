//! Track / album / artist / genre listings + home feed + lyrics.
//! Byte-compatible with Python `routes/tracks.py`.

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;

use crate::auth::extractors::{AdminUser, OptionalUser};
use crate::error::{AppError, AppResult};
use crate::state::AppState;
use crate::util::{
    album_key_sql, escape_like, normalize, strip_featured_artist, strip_featured_sql, ALBUM_KEY,
};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/tracks", get(list_tracks))
        .route("/api/tracks/{track_id}", get(get_track))
        .route("/api/tracks/{track_id}/similar", get(get_similar))
        .route("/api/tracks/{track_id}/gain", get(get_gain))
        .route(
            "/api/tracks/{track_id}/lyrics",
            get(get_lyrics).put(update_lyrics),
        )
        .route("/api/albums", get(list_albums))
        .route("/api/albums/tracks", get(list_album_tracks))
        .route("/api/artist-image/{*artist_name}", get(artist_image))
        .route("/api/artists", get(list_artists))
        .route("/api/artists/tracks", get(list_artist_tracks))
        .route("/api/genres", get(list_genres))
        .route("/api/genres/tracks", get(list_genre_tracks))
        .route("/api/home", get(home_feed))
        .route("/api/duplicates", get(list_duplicates))
}

// ── Query params ────────────────────────────────────────────────────────────

/// Phase 5: hard ceiling for one `/api/tracks` page (`limit=0` still means
/// "no paging"). Keeps a crafted query string from requesting an unbounded
/// response.
const MAX_PAGE_LIMIT: i64 = 10_000;

/// Phase 5: ceiling for `/api/tracks/{id}/similar`.
const MAX_SIMILAR_LIMIT: i64 = 200;

#[derive(Deserialize)]
pub struct ListTracksQuery {
    search: Option<String>,
    #[serde(default)]
    limit: i64,
    #[serde(default)]
    offset: i64,
}

#[derive(Deserialize)]
struct AlbumTracksQuery {
    album: String,
    /// Phase 5: honored like Python — without it the endpoint returned every
    /// track sharing the album *name*, including other artists' albums.
    #[serde(default)]
    artist: Option<String>,
}

#[derive(Deserialize)]
struct ArtistTracksQuery {
    artist: String,
}

#[derive(Deserialize)]
struct GenreTracksQuery {
    genre: String,
}

#[derive(Deserialize)]
struct GroupedQuery {
    #[serde(default)]
    grouped: bool,
}

#[derive(Deserialize)]
struct SimilarQuery {
    #[serde(default = "default_similar_limit")]
    limit: i64,
}
fn default_similar_limit() -> i64 {
    20
}

#[derive(Deserialize)]
struct UpdateLyricsBody {
    #[serde(default)]
    lyrics: String,
}

// ── Tracks ──────────────────────────────────────────────────────────────────

async fn list_tracks(
    State(app): State<AppState>,
    Query(q): Query<ListTracksQuery>,
) -> AppResult<Json<Value>> {
    // Phase 5: validate the paging inputs. `limit <= 0` keeps its original
    // meaning of "no paging, return everything"; positive limits are capped
    // so `?limit=999999999` can't ask for an unbounded page, and a negative
    // offset is clamped to 0 instead of reaching SQLite.
    let limit = q.limit.clamp(0, MAX_PAGE_LIMIT);
    let offset = q.offset.max(0);
    let limit_clause = if limit > 0 { " LIMIT ? OFFSET ?" } else { "" };
    let order =
        "ORDER BY COALESCE(NULLIF(album_artist,''), artist), album, disc_number, track_number";

    // One predicate, shared by the page query and the count query. The
    // LIKE patterns are bound, never interpolated — they come from the
    // query string.
    let mut clauses: Vec<String> = Vec::new();
    let mut params: Vec<String> = Vec::new();
    if let Some(search) = q.search.filter(|s| !s.is_empty()) {
        let safe = escape_like(&search);
        let normalized = normalize(&search);
        let like_pattern = format!("%{safe}%");
        let norm_pattern = format!("%{}%", escape_like(&normalized));

        let mut raw: Vec<String> = Vec::new();
        for col in ["title", "artist", "album"] {
            raw.push(format!("{col} LIKE ? ESCAPE '\\'"));
        }
        clauses.push(format!("({})", raw.join(" OR ")));
        for _ in 0..3 {
            params.push(like_pattern.clone());
        }

        // Normalized spelling only differs from the raw one when the search
        // contains accented/upper characters worth folding.
        if normalized.to_lowercase() != search.to_lowercase() {
            let mut norm: Vec<String> = Vec::new();
            for col in ["title", "artist", "album"] {
                norm.push(format!("{col} LIKE ? ESCAPE '\\'"));
            }
            clauses.push(format!("({})", norm.join(" OR ")));
            for _ in 0..3 {
                params.push(norm_pattern.clone());
            }
        }
    }
    let where_clause = if clauses.is_empty() {
        String::new()
    } else if clauses.len() == 1 {
        format!("WHERE {}", clauses[0])
    } else {
        format!("WHERE {} OR {}", clauses[0], clauses[1])
    };

    // Phase 5: `SELECT *` straight away — the old `SELECT id` + per-id
    // `fetch_track` issued one extra query per row (N+1).
    let sql = format!("SELECT * FROM tracks {where_clause} {order} {limit_clause}");
    let mut query = sqlx::query(&sql);
    for p in &params {
        query = query.bind(p);
    }
    if limit > 0 {
        query = query.bind(limit).bind(offset);
    }
    let rows = query
        .fetch_all(&app.pool)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;
    let tracks = rows_to_tracks(&rows);

    if limit > 0 {
        // Phase 5: `total` used to be `COUNT(*) FROM tracks`, so a search
        // reported the whole library size as its match count.
        let count_sql = format!("SELECT COUNT(*) FROM tracks {where_clause}");
        let mut count_query = sqlx::query_as::<_, (i64,)>(&count_sql);
        for p in &params {
            count_query = count_query.bind(p);
        }
        let (total,): (i64,) = count_query
            .fetch_one(&app.pool)
            .await
            .map_err(|e| AppError::Internal(e.into()))?;
        Ok(Json(json!({
            "tracks": tracks,
            "total": total,
            "limit": limit,
            "offset": offset,
        })))
    } else {
        Ok(Json(serde_json::Value::Array(tracks)))
    }
}

async fn fetch_track(app: &AppState, id: i64, include_paths: bool) -> AppResult<Value> {
    let row = sqlx::query("SELECT * FROM tracks WHERE id = ?")
        .bind(id)
        .fetch_optional(&app.pool)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;
    match row {
        Some(r) => {
            let mut v = json!({
                "id": r.get::<i64, _>("id"),
                "title": r.get::<Option<String>, _>("title"),
                "artist": r.get::<Option<String>, _>("artist"),
                "album_artist": r.get::<Option<String>, _>("album_artist"),
                "album": r.get::<Option<String>, _>("album"),
                "track_number": r.get::<Option<i64>, _>("track_number"),
                "disc_number": r.get::<Option<i64>, _>("disc_number"),
                "genre": r.get::<Option<String>, _>("genre"),
                "year": r.get::<Option<i64>, _>("year"),
                "duration": r.get::<Option<f64>, _>("duration"),
                "has_cover": r.get::<Option<i64>, _>("has_cover"),
                "play_count": r.get::<Option<i64>, _>("play_count"),
                "lyrics": r.get::<Option<String>, _>("lyrics"),
                "cover_hash": r.get::<Option<String>, _>("cover_hash"),
                "artist_img_hash": r.get::<Option<String>, _>("artist_img_hash"),
                "created_at": r.get::<Option<String>, _>("created_at"),
            });
            // Phase 3: absolute paths/content hashes are server internals —
            // only admins get them (lists never do). Python leaked both to
            // every anonymous caller.
            if include_paths {
                v["file_path"] = json!(r.get::<String, _>("file_path"));
                v["file_hash"] = json!(r.get::<Option<String>, _>("file_hash"));
            }
            Ok(v)
        }
        None => Err(AppError::NotFound("Track not found".into())),
    }
}

async fn get_track(
    State(app): State<AppState>,
    OptionalUser(user): OptionalUser,
    Path(track_id): Path<i64>,
) -> AppResult<Json<Value>> {
    // Admins keep the file path in Track Info; anonymous/user clients don't
    // get the server's filesystem layout back.
    let include_paths = user.map(|u| u.is_admin != 0).unwrap_or(false);
    Ok(Json(fetch_track(&app, track_id, include_paths).await?))
}

async fn get_similar(
    State(app): State<AppState>,
    Path(track_id): Path<i64>,
    Query(q): Query<SimilarQuery>,
) -> AppResult<Json<Value>> {
    let track = sqlx::query("SELECT id, genre, artist, album_artist FROM tracks WHERE id = ?")
        .bind(track_id)
        .fetch_optional(&app.pool)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;
    let Some(track) = track else {
        return Err(AppError::NotFound("Track not found".into()));
    };
    let genre = track.get::<Option<String>, _>("genre");
    let artist = track.get::<Option<String>, _>("artist");
    let album_artist = track.get::<Option<String>, _>("album_artist");
    let match_artist = album_artist.filter(|s| !s.is_empty()).or(artist);

    // Phase 5: two fixes over the port —
    //  1. `genre IS ?` matched *every* genre-less track whenever the source
    //     track also had no genre, so "similar tracks" returned a random
    //     slice of the whole library. Python only ever does `genre = ?`,
    //     which is never true for NULL.
    //  2. `limit` went straight into SQL: SQLite reads `LIMIT -1` as
    //     "no limit", so `?limit=-1` dumped the entire library.
    let limit = q.limit.clamp(0, MAX_SIMILAR_LIMIT);

    let ids: Vec<(i64,)> = sqlx::query_as(
        r#"SELECT DISTINCT id FROM tracks
           WHERE id != ? AND (genre = ? OR artist = ?)
           ORDER BY CASE WHEN artist = ? THEN 0 ELSE 1 END, RANDOM()
           LIMIT ?"#,
    )
    .bind(track_id)
    .bind(&genre)
    .bind(&match_artist)
    .bind(&match_artist)
    .bind(limit)
    .fetch_all(&app.pool)
    .await
    .map_err(|e| AppError::Internal(e.into()))?;

    let mut out = Vec::with_capacity(ids.len());
    for (id,) in ids {
        out.push(fetch_track(&app, id, false).await?);
    }
    Ok(Json(serde_json::Value::Array(out)))
}

/// ReplayGain — reads the tag live from the file via lofty.
/// Returns `gain: null` when the tag is missing (same shape as Python with
/// no tag).
async fn get_gain(
    State(app): State<AppState>,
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

    // Read REPLAYGAIN_TRACK_GAIN live from the file via lofty (Phase 5).
    let gain = tokio::task::spawn_blocking(move || {
        use lofty::file::TaggedFileExt;
        let tagged = lofty::read_from_path(&file_path).ok()?;
        let tag = tagged.primary_tag().or_else(|| tagged.first_tag())?;
        tag.get_string(lofty::tag::ItemKey::ReplayGainTrackGain)
            .map(|s| s.to_string())
    })
    .await
    .ok()
    .flatten();

    Ok(Json(json!({ "gain": gain })))
}

async fn get_lyrics(
    State(app): State<AppState>,
    Path(track_id): Path<i64>,
) -> AppResult<Json<Value>> {
    let row = sqlx::query(
        "SELECT lyrics, artist, title, album, file_path, duration FROM tracks WHERE id = ?",
    )
    .bind(track_id)
    .fetch_optional(&app.pool)
    .await
    .map_err(|e| AppError::Internal(e.into()))?;
    let Some(row) = row else {
        return Err(AppError::NotFound("Track not found".into()));
    };
    let mut lyrics = row.get::<Option<String>, _>("lyrics");
    if lyrics.is_none() {
        let artist = row.get::<Option<String>, _>("artist").unwrap_or_default();
        let title = row.get::<Option<String>, _>("title").unwrap_or_default();
        let album = row.get::<Option<String>, _>("album").unwrap_or_default();
        let file_path = row.get::<String, _>("file_path");
        let duration = row.get::<Option<f64>, _>("duration");
        // Best available: LRCLIB word-synced -> line-synced -> plain -> embedded tags.
        let fetched = crate::services::lyrics::fetch_from_lrclib(&artist, &title, &album, duration)
            .await
            .or_else(|| crate::services::lyrics::extract_embedded_lyrics(&file_path));
        if let Some(text) = fetched {
            sqlx::query("UPDATE tracks SET lyrics = ? WHERE id = ?")
                .bind(&text)
                .bind(track_id)
                .execute(&app.pool)
                .await
                .map_err(|e| AppError::Internal(e.into()))?;
            lyrics = Some(text);
        }
    }
    Ok(Json(json!({ "lyrics": lyrics })))
}

/// Lyrics edit — **admin-only** (the library is shared, so this used to be an
/// IDOR where any logged-in user could rewrite any track's lyrics; Python has
/// the same hole and no track-existence check either). Also writes the
/// companion `.lrc` like the admin path, so the edit survives rescans.
async fn update_lyrics(
    State(app): State<AppState>,
    AdminUser(_user): AdminUser,
    Path(track_id): Path<i64>,
    Json(body): Json<UpdateLyricsBody>,
) -> AppResult<Json<Value>> {
    let file_path = sqlx::query("SELECT file_path FROM tracks WHERE id = ?")
        .bind(track_id)
        .fetch_optional(&app.pool)
        .await
        .map_err(|e| AppError::Internal(e.into()))?
        .map(|row| row.get::<String, _>("file_path"))
        .ok_or_else(|| AppError::NotFound("Track not found".into()))?;
    crate::routes::admin::library::save_lyrics_to_track(&app, track_id, &body.lyrics, &file_path)
        .await?;
    Ok(Json(json!({ "ok": true })))
}

// ── Albums ──────────────────────────────────────────────────────────────────

async fn list_albums(
    State(app): State<AppState>,
    Query(q): Query<GroupedQuery>,
) -> AppResult<Json<Value>> {
    // Phase 5: an album is (name, artist) — grouping by name alone merged
    // unrelated albums that happen to share a title (Python grouped by
    // `album, COALESCE(NULLIF(album_artist,''), artist)`; the port
    // regressed to `GROUP BY album`). `artist`/`album_artist` are
    // aggregate-picked so they are deterministic within the group.
    // Phase 9: the grouping key is featured-normalised (util::album_key_sql)
    // so one "Korn ft. Ice Cube" track no longer splits its album — artist
    // listings deliberately keep the raw key.
    let sql = format!(
        r#"SELECT album,
                  COALESCE(MIN(NULLIF(album_artist,'')), MIN(artist)) as artist,
                  MIN(NULLIF(album_artist,'')) as album_artist,
                  COUNT(*) as track_count,
                  MAX(has_cover) as has_cover, MIN(id) as cover_track_id
           FROM tracks
           WHERE album IS NOT NULL
           GROUP BY album, {key}
           ORDER BY {key}, album"#,
        key = album_key_sql()
    );
    let rows = sqlx::query(&sql)
        .fetch_all(&app.pool)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;

    let albums: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "album": r.get::<Option<String>, _>("album"),
                "artist": r.get::<Option<String>, _>("artist"),
                "album_artist": r.get::<Option<String>, _>("album_artist"),
                "track_count": r.get::<i64, _>("track_count"),
                "has_cover": r.get::<Option<i64>, _>("has_cover"),
                "cover_track_id": r.get::<Option<i64>, _>("cover_track_id"),
            })
        })
        .collect();

    if !q.grouped {
        return Ok(Json(serde_json::Value::Array(albums)));
    }

    // Group editions: base name + artist → versions[]
    use std::collections::BTreeMap;
    let mut groups: BTreeMap<(String, String), Value> = BTreeMap::new();
    for a in &albums {
        let name = a["album"].as_str().unwrap_or("");
        let base = base_album_name(name);
        let artist = a["album_artist"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| a["artist"].as_str())
            .unwrap_or("")
            .to_string();
        let key = (base.clone(), artist.clone());
        groups
            .entry(key)
            .or_insert_with(|| json!({ "base_album": base, "artist": artist, "versions": [] }))
            .get_mut("versions")
            .and_then(|v| v.as_array_mut())
            .expect("versions array")
            .push(a.clone());
    }

    let mut out: Vec<Value> = groups.into_values().collect();
    out.sort_by(|a, b| {
        let aa = a["artist"].as_str().unwrap_or("").to_lowercase();
        let bb = b["artist"].as_str().unwrap_or("").to_lowercase();
        aa.cmp(&bb).then_with(|| {
            let ab = a["base_album"].as_str().unwrap_or("").to_lowercase();
            let bb2 = b["base_album"].as_str().unwrap_or("").to_lowercase();
            ab.cmp(&bb2)
        })
    });
    Ok(Json(serde_json::Value::Array(out)))
}

/// Strip edition suffixes: "Album (Deluxe Edition)" → "Album".
fn base_album_name(name: &str) -> String {
    if name.is_empty() {
        return name.to_string();
    }
    // Mirror the Python _EDITION_PATTERN — bracketed edition tokens.
    lazy_edition_re().replace_all(name, "").trim().to_string()
}

fn lazy_edition_re() -> &'static regex::Regex {
    use std::sync::OnceLock;
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(
            r#"(?i)\s*[\(\[]\s*\d*\s*(?:Deluxe\s*(?:Edition|Version)?|Remaster(?:ed)?|Expanded\s*(?:Edition|Version)?|Bonus\s*Track\s*(?:Edition|Version)?|Special\s*(?:Edition|Version)?|Collector'?s?\s*(?:Edition|Version)?|Limited\s*(?:Edition|Version)?|Super\s*Deluxe|Disk\s*\d+|Disc\s*\d+|Version\s*\d+|Anniversary\s*(?:Edition)?|Reissue|Original|Single|Explicit|Clean)\s*[\)\]]"#,
        )
        .expect("edition regex")
    })
}

async fn list_album_tracks(
    State(app): State<AppState>,
    Query(q): Query<AlbumTracksQuery>,
) -> AppResult<Json<Value>> {
    // Phase 5: identity is (album, artist) — the frontend already sends
    // `artist`, but the port dropped the filter, so clicking one album
    // returned every same-named album in the library too. When `artist` is
    // omitted we keep the name-only fallback (Python does the same).
    // Phase 9: both sides are featured-normalised, so the merged album row's
    // artist ("Korn") and the raw tag ("Korn ft. Ice Cube") resolve to the
    // same album and no track is left behind.
    let rows = if let Some(artist) = q.artist.filter(|a| !a.is_empty()) {
        let sql = format!(
            "SELECT * FROM tracks
             WHERE album = ? AND {key} = ?
             ORDER BY COALESCE(disc_number, 1), COALESCE(track_number, 999999), id",
            key = album_key_sql()
        );
        sqlx::query(&sql)
            .bind(&q.album)
            .bind(strip_featured_artist(&artist))
            .fetch_all(&app.pool)
            .await
            .map_err(|e| AppError::Internal(e.into()))?
    } else {
        sqlx::query(
            "SELECT * FROM tracks WHERE album = ?
             ORDER BY COALESCE(disc_number, 1), COALESCE(track_number, 999999), id",
        )
        .bind(&q.album)
        .fetch_all(&app.pool)
        .await
        .map_err(|e| AppError::Internal(e.into()))?
    };
    Ok(Json(Value::Array(rows_to_tracks(&rows))))
}

// ── Artists ─────────────────────────────────────────────────────────────────

async fn list_artists(State(app): State<AppState>) -> AppResult<Json<Value>> {
    let rows = sqlx::query(
        r#"SELECT COALESCE(NULLIF(album_artist,''), artist) as artist,
                  COUNT(*) as track_count,
                  COUNT(DISTINCT album) as album_count,
                  MIN(id) as cover_track_id
           FROM tracks
           WHERE artist IS NOT NULL
           GROUP BY COALESCE(NULLIF(album_artist,''), artist)
           ORDER BY COALESCE(NULLIF(album_artist,''), artist)"#,
    )
    .fetch_all(&app.pool)
    .await
    .map_err(|e| AppError::Internal(e.into()))?;

    let out: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "artist": r.get::<Option<String>, _>("artist"),
                "track_count": r.get::<i64, _>("track_count"),
                "album_count": r.get::<i64, _>("album_count"),
                "cover_track_id": r.get::<Option<i64>, _>("cover_track_id"),
            })
        })
        .collect();
    Ok(Json(serde_json::Value::Array(out)))
}

async fn list_artist_tracks(
    State(app): State<AppState>,
    Query(q): Query<ArtistTracksQuery>,
) -> AppResult<Json<Value>> {
    let rows = sqlx::query(
        r#"SELECT * FROM tracks
           WHERE COALESCE(NULLIF(album_artist,''), artist) = ?
           ORDER BY album, disc_number, track_number"#,
    )
    .bind(&q.artist)
    .fetch_all(&app.pool)
    .await
    .map_err(|e| AppError::Internal(e.into()))?;
    Ok(Json(Value::Array(rows_to_tracks(&rows))))
}

// ── Genres ──────────────────────────────────────────────────────────────────

async fn list_genres(State(app): State<AppState>) -> AppResult<Json<Value>> {
    let rows = sqlx::query(
        r#"SELECT genre, COUNT(*) as track_count,
                  COUNT(DISTINCT album) as album_count
           FROM tracks
           WHERE genre IS NOT NULL AND genre != ''
           GROUP BY genre
           ORDER BY genre"#,
    )
    .fetch_all(&app.pool)
    .await
    .map_err(|e| AppError::Internal(e.into()))?;

    let out: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "genre": r.get::<Option<String>, _>("genre"),
                "track_count": r.get::<i64, _>("track_count"),
                "album_count": r.get::<i64, _>("album_count"),
            })
        })
        .collect();
    Ok(Json(serde_json::Value::Array(out)))
}

async fn list_genre_tracks(
    State(app): State<AppState>,
    Query(q): Query<GenreTracksQuery>,
) -> AppResult<Json<Value>> {
    let rows = sqlx::query(
        "SELECT * FROM tracks WHERE genre = ? ORDER BY album, disc_number, track_number",
    )
    .bind(&q.genre)
    .fetch_all(&app.pool)
    .await
    .map_err(|e| AppError::Internal(e.into()))?;
    Ok(Json(Value::Array(rows_to_tracks(&rows))))
}

// ── Home feed ───────────────────────────────────────────────────────────────

async fn home_feed(State(app): State<AppState>, headers: HeaderMap) -> AppResult<Json<Value>> {
    let token = headers
        .get("token")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let user = match token {
        Some(t) => crate::auth::session::get_user_from_token(&app.pool, &t)
            .await
            .map_err(|e| AppError::Internal(e.into()))?,
        None => None,
    };

    // Recently played (only for logged-in users, per Python)
    //
    // Phase 5: scoped to `ph.user_id` — it used to return the most recent
    // plays of *any* user, so everyone on the server saw the same feed.
    // Rows recorded before the `user_id` migration are NULL and therefore
    // unattributable (they are not shown to anyone).
    let recently_played = if let Some(u) = &user {
        let rows = sqlx::query(
            r#"SELECT DISTINCT t.* FROM play_history ph
               JOIN tracks t ON ph.track_id = t.id
               WHERE ph.user_id = ?
               GROUP BY t.id
               ORDER BY MAX(ph.played_at) DESC
               LIMIT 20"#,
        )
        .bind(u.id)
        .fetch_all(&app.pool)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;
        rows_to_tracks(&rows)
    } else {
        vec![]
    };

    // Recommended albums (12 random)
    //
    // Phase 5: `GROUP BY t.album, t.artist` split a single (album,
    // album_artist) group into several cards whenever the tracks carry
    // different per-track artists — duplicate album cards on the home page.
    // Group by the same identity key the JOIN matches on.
    // Phase 9: the key is featured-normalised everywhere (subquery, JOIN and
    // GROUP BY must agree), so a "Korn ft. Ice Cube" track stays in its
    // album card.
    let rec_key = strip_featured_sql(ALBUM_KEY);
    let rec_key_t = strip_featured_sql("COALESCE(NULLIF(t.album_artist,''), t.artist)");
    let rec_sql = format!(
        r#"SELECT t.album,
                  COALESCE(MIN(NULLIF(t.album_artist,'')), MIN(t.artist)) as artist,
                  MIN(NULLIF(t.album_artist,'')) as album_artist,
                  COUNT(*) as track_count, MAX(t.has_cover) as has_cover, MIN(t.id) as cover_track_id
           FROM tracks t JOIN (
               SELECT DISTINCT album, {key} as artist_key
               FROM tracks WHERE album IS NOT NULL
               ORDER BY RANDOM() LIMIT 12
           ) r ON t.album = r.album AND {key_t} = r.artist_key
           GROUP BY t.album, {key_t}"#,
        key = rec_key,
        key_t = rec_key_t
    );
    let rec_album_rows = sqlx::query(&rec_sql)
        .fetch_all(&app.pool)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;
    let recommended_albums: Vec<Value> = rec_album_rows
        .iter()
        .map(|r| {
            json!({
                "album": r.get::<Option<String>, _>("album"),
                "artist": r.get::<Option<String>, _>("artist"),
                "album_artist": r.get::<Option<String>, _>("album_artist"),
                "track_count": r.get::<i64, _>("track_count"),
                "has_cover": r.get::<Option<i64>, _>("has_cover"),
                "cover_track_id": r.get::<Option<i64>, _>("cover_track_id"),
            })
        })
        .collect();

    // Recommended tracks (20 random)
    let rec_track_rows = sqlx::query("SELECT * FROM tracks ORDER BY RANDOM() LIMIT 20")
        .fetch_all(&app.pool)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;
    let recommended_tracks = rows_to_tracks(&rec_track_rows);

    // Recommended artists (12 random)
    let rec_artist_rows = sqlx::query(
        r#"SELECT COALESCE(NULLIF(t.album_artist,''), t.artist) as artist,
                  COUNT(*) as track_count, COUNT(DISTINCT t.album) as album_count,
                  MIN(t.id) as cover_track_id
           FROM tracks t JOIN (
               SELECT DISTINCT COALESCE(NULLIF(album_artist,''), artist) as artist_key
               FROM tracks WHERE artist IS NOT NULL
               ORDER BY RANDOM() LIMIT 12
           ) r ON COALESCE(NULLIF(t.album_artist,''), t.artist) = r.artist_key
           GROUP BY COALESCE(NULLIF(t.album_artist,''), t.artist)"#,
    )
    .fetch_all(&app.pool)
    .await
    .map_err(|e| AppError::Internal(e.into()))?;
    let recommended_artists: Vec<Value> = rec_artist_rows
        .iter()
        .map(|r| {
            json!({
                "artist": r.get::<Option<String>, _>("artist"),
                "track_count": r.get::<i64, _>("track_count"),
                "album_count": r.get::<i64, _>("album_count"),
                "cover_track_id": r.get::<Option<i64>, _>("cover_track_id"),
            })
        })
        .collect();

    // Playlists (only for logged-in users)
    let playlists = if let Some(u) = &user {
        let rows = sqlx::query(
            r#"SELECT p.*, COUNT(pt.id) as track_count
               FROM playlists p
               LEFT JOIN playlist_tracks pt ON pt.playlist_id = p.id
               WHERE p.user_id = ?
               GROUP BY p.id
               ORDER BY RANDOM() LIMIT 6"#,
        )
        .bind(u.id)
        .fetch_all(&app.pool)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;
        rows.iter()
            .map(|r| {
                json!({
                    "id": r.get::<i64, _>("id"),
                    "name": r.get::<String, _>("name"),
                    "user_id": r.get::<i64, _>("user_id"),
                    "folder_id": r.get::<Option<i64>, _>("folder_id"),
                    "created_at": r.get::<Option<String>, _>("created_at"),
                    "track_count": r.get::<i64, _>("track_count"),
                })
            })
            .collect::<Vec<_>>()
    } else {
        vec![]
    };

    Ok(Json(json!({
        "recently_played": recently_played,
        "recommended_albums": recommended_albums,
        "recommended_tracks": recommended_tracks,
        "recommended_artists": recommended_artists,
        "playlists": playlists,
    })))
}

// ── Duplicates ──────────────────────────────────────────────────────────────

/// Phase 5: single pass instead of a self-join.
///
/// The old SQL compared `LOWER(title)`/`LOWER(artist)` across every pair of
/// rows with no index usable for those expressions — O(n²) with a function
/// call per comparison, so a few thousand tracks made `/api/duplicates`
/// crawl. Grouping by the same key in Rust is O(n) plus only the (small)
/// pairs inside each group.
async fn list_duplicates(State(app): State<AppState>) -> AppResult<Json<Value>> {
    struct Dup {
        id: i64,
        title: Option<String>,
        artist: Option<String>,
        album: Option<String>,
        duration: Option<f64>,
        file_path: String,
    }

    let rows: Vec<Dup> =
        sqlx::query("SELECT id, title, artist, album, duration, file_path FROM tracks ORDER BY id")
            .fetch_all(&app.pool)
            .await
            .map_err(|e| AppError::Internal(e.into()))?
            .iter()
            .map(|r| Dup {
                id: r.get("id"),
                title: r.get("title"),
                artist: r.get("artist"),
                album: r.get("album"),
                duration: r.get("duration"),
                file_path: r.get::<Option<String>, _>("file_path").unwrap_or_default(),
            })
            .collect();

    // SQLite's LOWER() only folds ASCII, so `to_ascii_lowercase()` keeps the
    // grouping identical to the query this replaces.
    let mut groups: std::collections::HashMap<(String, String), Vec<usize>> =
        std::collections::HashMap::new();
    for (i, t) in rows.iter().enumerate() {
        let key = (
            t.title.as_deref().unwrap_or("").to_ascii_lowercase(),
            t.artist.as_deref().unwrap_or("").to_ascii_lowercase(),
        );
        groups.entry(key).or_default().push(i);
    }

    // (sort key, index of t1, index of t2) — `t1.id < t2.id` holds because
    // the rows were fetched in id order and indices increase with it.
    let mut pairs: Vec<(&Option<String>, usize, usize)> = Vec::new();
    for idxs in groups.values() {
        for a in 0..idxs.len() {
            for b in (a + 1)..idxs.len() {
                let d1 = rows[idxs[a]].duration.unwrap_or(0.0);
                let d2 = rows[idxs[b]].duration.unwrap_or(0.0);
                if (d1 - d2).abs() < 2.0 {
                    pairs.push((&rows[idxs[a]].title, idxs[a], idxs[b]));
                }
            }
        }
    }
    // `ORDER BY t1.title` like the SQL did; ids break ties deterministically.
    pairs.sort_by(|a, b| {
        a.0.cmp(b.0)
            .then_with(|| rows[a.1].id.cmp(&rows[b.1].id))
            .then_with(|| rows[a.2].id.cmp(&rows[b.2].id))
    });

    let out: Vec<Value> = pairs
        .iter()
        .map(|(_, i1, i2)| {
            let (t1, t2) = (&rows[*i1], &rows[*i2]);
            json!({
                "id1": t1.id,
                "id2": t2.id,
                "title": t1.title,
                "artist": t1.artist,
                "album": t1.album,
                "duration": t1.duration,
                "file1": t1.file_path,
                "file2": t2.file_path,
            })
        })
        .collect();
    Ok(Json(serde_json::Value::Array(out)))
}

// ── Artist image (Deezer + SVG fallback) ────────────────────────────────────

async fn artist_image(State(app): State<AppState>, Path(artist_name): Path<String>) -> Response {
    let safe_name = {
        let t = artist_name.trim();
        if t.is_empty() {
            "?".to_string()
        } else {
            t.to_string()
        }
    };

    let cache_key = md5_hex(&safe_name.to_lowercase())[..16].to_string();
    for (ext, mt) in [
        ("jpg", "image/jpeg"),
        ("png", "image/png"),
        ("webp", "image/webp"),
    ] {
        let p = app
            .config
            .covers_dir
            .join(format!("artist_{cache_key}.{ext}"));
        if p.exists() {
            return file_response(p, mt, 86400).await;
        }
    }

    // Deezer fetch (services::artist_image); on failure the gradient SVG
    // below is used as the fallback.
    if let Some(resp) =
        crate::services::artist_image::fetch_deezer(&safe_name, &cache_key, &app.config.covers_dir)
            .await
    {
        return resp;
    }

    // Gradient SVG fallback
    let h = md5_hex(&safe_name);
    let hue1 = i64::from_str_radix(&h[..2], 16).unwrap_or(0) % 360;
    let hue2 = (hue1 + 40) % 360;
    let initial = safe_name
        .chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "?".into());
    let svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="200" viewBox="0 0 200 200">
      <defs><linearGradient id="g" x1="0%" y1="0%" x2="100%" y2="100%">
        <stop offset="0%" style="stop-color:hsl({hue1},60%,35%)"/>
        <stop offset="100%" style="stop-color:hsl({hue2},60%,45%)"/>
      </linearGradient></defs>
      <rect width="200" height="200" rx="40" fill="url(#g)"/>
      <text x="100" y="120" text-anchor="middle" fill="rgba(255,255,255,0.85)" font-size="80" font-family="system-ui,sans-serif" font-weight="600">{initial}</text>
    </svg>"#
    );
    (
        StatusCode::OK,
        [
            ("content-type", "image/svg+xml"),
            ("cache-control", "public, max-age=3600"),
        ],
        svg,
    )
        .into_response()
}

/// Phase 5: async — this ran `std::fs::read` directly inside the async
/// handler, blocking a runtime worker thread for every image request.
async fn file_response(path: std::path::PathBuf, mime: &str, max_age: u64) -> Response {
    match tokio::fs::read(&path).await {
        Ok(bytes) => (
            StatusCode::OK,
            [
                ("content-type", mime.to_string()),
                ("cache-control", format!("public, max-age={max_age}")),
            ],
            bytes,
        )
            .into_response(),
        Err(_) => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

fn md5_hex(s: &str) -> String {
    use md5::Digest;
    format!("{:x}", md5::Md5::digest(s.as_bytes()))
}

// ── Shared helpers ──────────────────────────────────────────────────────────

/// Shared track-row → JSON shape (also used by playlists/favorites joins).
///
/// Phase 3: `file_path`/`file_hash` are **not** included — every list
/// endpoint is anonymous and used to broadcast the server's filesystem
/// layout and content hashes. The single-track endpoint re-adds them for
/// admins only; playlist export and Subsonic build their own shapes.
pub(crate) fn row_to_track(r: &sqlx::sqlite::SqliteRow) -> Value {
    json!({
        "id": r.get::<i64, _>("id"),
        "title": r.get::<Option<String>, _>("title"),
        "artist": r.get::<Option<String>, _>("artist"),
        "album_artist": r.get::<Option<String>, _>("album_artist"),
        "album": r.get::<Option<String>, _>("album"),
        "track_number": r.get::<Option<i64>, _>("track_number"),
        "disc_number": r.get::<Option<i64>, _>("disc_number"),
        "genre": r.get::<Option<String>, _>("genre"),
        "year": r.get::<Option<i64>, _>("year"),
        "duration": r.get::<Option<f64>, _>("duration"),
        "has_cover": r.get::<Option<i64>, _>("has_cover"),
        "play_count": r.get::<Option<i64>, _>("play_count"),
        "lyrics": r.get::<Option<String>, _>("lyrics"),
        "cover_hash": r.get::<Option<String>, _>("cover_hash"),
        "artist_img_hash": r.get::<Option<String>, _>("artist_img_hash"),
        "created_at": r.get::<Option<String>, _>("created_at"),
    })
}

fn rows_to_tracks(rows: &[sqlx::sqlite::SqliteRow]) -> Vec<Value> {
    rows.iter().map(row_to_track).collect()
}
