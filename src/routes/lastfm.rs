//! Last.fm: status/connect/disconnect/now-playing/scrobble — port of
//! Python `routes/lastfm.py` (same request/response contracts the
//! `settings.js` tab and `player.js` scrobbler expect).

use axum::extract::{Json, State};
use axum::routing::{get, post};
use axum::Router;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::auth::extractors::{AuthUser, OptionalUser};
use crate::error::{AppError, AppResult};
use crate::state::AppState;

const LASTFM_API_URL: &str = "https://ws.audioscrobbler.com/2.0/";

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/lastfm/status", get(status))
        .route("/api/lastfm/connect", post(connect))
        .route("/api/lastfm/disconnect", post(disconnect))
        .route("/api/lastfm/now-playing", post(now_playing))
        .route("/api/lastfm/scrobble", post(scrobble))
}

#[derive(Deserialize)]
pub struct ConnectBody {
    pub username: String,
    pub password: String,
}

#[derive(Deserialize)]
pub struct NowPlayingBody {
    pub artist: String,
    pub track: String,
    #[serde(default)]
    pub album: String,
    #[serde(default)]
    pub duration: i64,
}

#[derive(Deserialize)]
pub struct ScrobbleBody {
    pub artist: String,
    pub track: String,
    #[serde(default)]
    pub album: String,
    #[serde(default)]
    pub timestamp: i64,
    #[serde(default)]
    pub duration: i64,
}

/// Python `_load_keys()` equivalent: keys come from config.json /
/// `MOIDIFY_LASTFM_KEY`(+`_SECRET`) — `Config::load()` already applied both
/// with the same precedence, so an empty string means "not configured".
fn keys_configured(app: &AppState) -> bool {
    !app.config.lastfm_api_key.is_empty() && !app.config.lastfm_api_secret.is_empty()
}

/// Python `_sign()`: md5 of sorted `key+value` pairs + api_secret.
fn sign(params: &[(String, String)], secret: &str) -> String {
    use md5::{Digest, Md5};
    let mut sorted: Vec<&(String, String)> = params.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    let mut raw = String::new();
    for (k, v) in sorted {
        raw.push_str(k);
        raw.push_str(v);
    }
    raw.push_str(secret);
    hex::encode(Md5::digest(raw.as_bytes()))
}

/// Python `_lastfm_post()`: signed form POST; transport failures come back
/// as the same `{"error": 999, "message": ...}` shape.
async fn lastfm_post(
    app: &AppState,
    method: &str,
    params: Vec<(String, String)>,
    sk: &str,
) -> Value {
    let mut all = params;
    all.push(("api_key".to_string(), app.config.lastfm_api_key.clone()));
    all.push(("method".to_string(), method.to_string()));
    if !sk.is_empty() {
        all.push(("sk".to_string(), sk.to_string()));
    }
    let api_sig = sign(&all, &app.config.lastfm_api_secret);
    all.push(("api_sig".to_string(), api_sig));
    all.push(("format".to_string(), "json".to_string()));

    use std::time::Duration;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build();
    let client = match client {
        Ok(c) => c,
        Err(e) => return json!({ "error": 999, "message": e.to_string() }),
    };
    match client.post(LASTFM_API_URL).form(&all).send().await {
        Ok(resp) => resp
            .json::<Value>()
            .await
            .unwrap_or_else(|e| json!({ "error": 999, "message": e.to_string() })),
        Err(e) => json!({ "error": 999, "message": e.to_string() }),
    }
}

/// Python `_get_session()` → (session_key, lastfm_username).
async fn get_session(app: &AppState, user_id: i64) -> (String, String) {
    let row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT session_key, lastfm_username FROM lastfm_settings WHERE user_id = ?",
    )
    .bind(user_id)
    .fetch_optional(&app.pool)
    .await
    .ok()
    .flatten();
    match row {
        Some((Some(sk), Some(name))) => (sk, name),
        Some((Some(sk), None)) => (sk, String::new()),
        _ => (String::new(), String::new()),
    }
}

/// Python `GET /api/lastfm/status` — anonymous callers get
/// `{"connected": false}` (no 401).
async fn status(
    State(app): State<AppState>,
    OptionalUser(user): OptionalUser,
) -> AppResult<Json<Value>> {
    let Some(user) = user else {
        return Ok(Json(json!({ "connected": false })));
    };
    let (sk, username) = get_session(&app, user.id).await;
    Ok(Json(json!({
        "connected": !sk.is_empty(),
        "username": username,
    })))
}

/// Python `POST /api/lastfm/connect` — `auth.getMobileSession`, stored per
/// user (upsert).
async fn connect(
    State(app): State<AppState>,
    AuthUser(user): AuthUser,
    Json(body): Json<ConnectBody>,
) -> AppResult<Json<Value>> {
    if !keys_configured(&app) {
        return Err(AppError::BadRequest(
            "Last.fm API not configured on server".into(),
        ));
    }

    let result = lastfm_post(
        &app,
        "auth.getMobileSession",
        vec![
            ("username".to_string(), body.username.clone()),
            ("password".to_string(), body.password.clone()),
        ],
        "",
    )
    .await;

    if result.get("error").and_then(Value::as_i64).unwrap_or(0) != 0
        || result.get("error").and_then(Value::as_str).is_some()
    {
        let msg = result
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("Last.fm auth failed");
        return Err(AppError::BadRequest(msg.to_string()));
    }

    let session_key = result
        .get("session")
        .and_then(|s| s.get("key"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if session_key.is_empty() {
        return Err(AppError::BadRequest("Failed to get session key".into()));
    }

    sqlx::query(
        "INSERT INTO lastfm_settings (user_id, lastfm_username, session_key)
         VALUES (?, ?, ?)
         ON CONFLICT(user_id) DO UPDATE SET
           lastfm_username = excluded.lastfm_username,
           session_key = excluded.session_key",
    )
    .bind(user.id)
    .bind(&body.username)
    .bind(session_key)
    .execute(&app.pool)
    .await
    .map_err(|e| AppError::Internal(e.into()))?;

    Ok(Json(json!({ "ok": true, "username": body.username })))
}

/// Python `POST /api/lastfm/disconnect`.
async fn disconnect(
    State(app): State<AppState>,
    AuthUser(user): AuthUser,
) -> AppResult<Json<Value>> {
    sqlx::query("DELETE FROM lastfm_settings WHERE user_id = ?")
        .bind(user.id)
        .execute(&app.pool)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;
    Ok(Json(json!({ "ok": true })))
}

/// Python `POST /api/lastfm/now-playing`.
async fn now_playing(
    State(app): State<AppState>,
    AuthUser(user): AuthUser,
    Json(body): Json<NowPlayingBody>,
) -> AppResult<Json<Value>> {
    let (sk, _) = get_session(&app, user.id).await;
    if sk.is_empty() {
        return Err(AppError::BadRequest("Last.fm not connected".into()));
    }

    let mut params = vec![
        ("artist".to_string(), body.artist.clone()),
        ("track".to_string(), body.track.clone()),
    ];
    if !body.album.is_empty() {
        params.push(("album".to_string(), body.album.clone()));
    }
    if body.duration > 0 {
        params.push(("duration".to_string(), body.duration.to_string()));
    }

    // Python ignores the result here (fire-and-forget parity).
    let _ = lastfm_post(&app, "track.updateNowPlaying", params, &sk).await;
    Ok(Json(json!({ "ok": true })))
}

/// Python `POST /api/lastfm/scrobble`.
async fn scrobble(
    State(app): State<AppState>,
    AuthUser(user): AuthUser,
    Json(body): Json<ScrobbleBody>,
) -> AppResult<Json<Value>> {
    let (sk, _) = get_session(&app, user.id).await;
    if sk.is_empty() {
        return Err(AppError::BadRequest("Last.fm not connected".into()));
    }

    let ts = if body.timestamp != 0 {
        body.timestamp
    } else {
        chrono::Utc::now().timestamp()
    };
    let mut params = vec![
        ("artist".to_string(), body.artist.clone()),
        ("track".to_string(), body.track.clone()),
        ("timestamp".to_string(), ts.to_string()),
    ];
    if !body.album.is_empty() {
        params.push(("album".to_string(), body.album.clone()));
    }
    if body.duration > 0 {
        params.push(("duration".to_string(), body.duration.to_string()));
    }

    let result = lastfm_post(&app, "track.scrobble", params, &sk).await;
    if result.get("error").and_then(Value::as_i64).unwrap_or(0) != 0
        || result.get("error").and_then(Value::as_str).is_some()
    {
        let msg = result
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("Scrobble failed");
        return Err(AppError::BadRequest(msg.to_string()));
    }
    Ok(Json(json!({ "ok": true })))
}
