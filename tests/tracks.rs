mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{get, get_auth, post_json, setup_admin, test_app};
use http_body_util::BodyExt;
use tower::ServiceExt;

/// Raw GET returning status + headers + body bytes (for HTML/binary checks).
async fn get_raw(app: &axum::Router, uri: &str) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let response = app
        .clone()
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, headers, bytes.to_vec())
}

/// Raw PUT JSON without auth helper.
async fn put_json(app: &axum::Router, uri: &str, body: &str) -> (StatusCode, serde_json::Value) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, json)
}

// ── Empty-library listings (Python test_tracks_empty et al.) ────────────────

#[tokio::test]
async fn tracks_empty_returns_bare_array() {
    let t = test_app().await;
    let (status, json) = get(t.router(), "/api/tracks").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json, serde_json::json!([]));
}

#[tokio::test]
async fn tracks_with_limit_returns_envelope() {
    let t = test_app().await;
    let (status, json) = get(t.router(), "/api/tracks?limit=10").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["tracks"], serde_json::json!([]));
    assert_eq!(json["total"], 0);
    assert_eq!(json["limit"], 10);
    assert_eq!(json["offset"], 0);
}

#[tokio::test]
async fn albums_empty_returns_bare_array() {
    let t = test_app().await;
    let (status, json) = get(t.router(), "/api/albums").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json, serde_json::json!([]));
}

#[tokio::test]
async fn albums_grouped_empty_returns_bare_array() {
    let t = test_app().await;
    let (status, json) = get(t.router(), "/api/albums?grouped=true").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json, serde_json::json!([]));
}

#[tokio::test]
async fn artists_empty_returns_bare_array() {
    let t = test_app().await;
    let (status, json) = get(t.router(), "/api/artists").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json, serde_json::json!([]));
}

#[tokio::test]
async fn genres_empty_returns_bare_array() {
    let t = test_app().await;
    let (status, json) = get(t.router(), "/api/genres").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json, serde_json::json!([]));
}

#[tokio::test]
async fn duplicates_empty_returns_bare_array() {
    let t = test_app().await;
    let (status, json) = get(t.router(), "/api/duplicates").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json, serde_json::json!([]));
}

#[tokio::test]
async fn home_feed_returns_expected_keys() {
    let t = test_app().await;
    let (status, json) = get(t.router(), "/api/home").await;
    assert_eq!(status, StatusCode::OK);
    assert!(json["recently_played"].is_array());
    assert!(json["recommended_albums"].is_array());
    assert!(json["recommended_tracks"].is_array());
    assert!(json["recommended_artists"].is_array());
    assert!(json["playlists"].is_array());
}

#[tokio::test]
async fn search_empty_query_returns_bare_array() {
    let t = test_app().await;
    let (status, json) = get(t.router(), "/api/tracks?search=").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json, serde_json::json!([]));
}

#[tokio::test]
async fn album_tracks_missing_album_returns_empty() {
    let t = test_app().await;
    let (status, json) = get(t.router(), "/api/albums/tracks?album=Nope").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json, serde_json::json!([]));
}

#[tokio::test]
async fn artist_tracks_missing_artist_returns_empty() {
    let t = test_app().await;
    let (status, json) = get(t.router(), "/api/artists/tracks?artist=Nope").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json, serde_json::json!([]));
}

#[tokio::test]
async fn genre_tracks_missing_genre_returns_empty() {
    let t = test_app().await;
    let (status, json) = get(t.router(), "/api/genres/tracks?genre=Nope").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json, serde_json::json!([]));
}

// ── Track detail / similar / gain 404s ───────────────────────────────────────

#[tokio::test]
async fn track_missing_returns_404_detail() {
    let t = test_app().await;
    let (status, json) = get(t.router(), "/api/tracks/999").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(json["detail"], "Track not found");
}

#[tokio::test]
async fn similar_missing_track_returns_404() {
    let t = test_app().await;
    let (status, _) = get(t.router(), "/api/tracks/999/similar").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn gain_missing_track_returns_404() {
    let t = test_app().await;
    let (status, _) = get(t.router(), "/api/tracks/999/gain").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn lyrics_missing_track_returns_404() {
    let t = test_app().await;
    let (status, _) = get(t.router(), "/api/tracks/999/lyrics").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

// ── Lyrics auth regression (Python test_lyrics_put_requires_auth) ────────────

#[tokio::test]
async fn lyrics_put_requires_auth() {
    let t = test_app().await;
    let (status, json) =
        put_json(t.router(), "/api/tracks/1/lyrics", r#"{"lyrics":"hacked"}"#).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let _ = json;
}

// ── Lyrics PUT authorization (Phase 3: was an IDOR + silent no-op) ──────────

/// PUT JSON with the `token` header.
async fn put_auth(
    app: &axum::Router,
    uri: &str,
    body: &str,
    token: &str,
) -> (StatusCode, serde_json::Value) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(uri)
                .header("content-type", "application/json")
                .header("token", token)
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, json)
}

/// Register + login a plain (non-admin) user, return its token.
async fn user_token(app: &axum::Router) -> String {
    let (status, json) = common::post_json(
        app,
        "/api/auth/register",
        r#"{"username":"bob","password":"TestPass123!"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "register: {json}");
    let (status, json) = common::post_json(
        app,
        "/api/auth/login",
        r#"{"username":"bob","password":"TestPass123!"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "login: {json}");
    json["token"].as_str().expect("token").to_string()
}

#[tokio::test]
async fn lyrics_put_forbidden_for_non_admin() {
    let t = test_app().await;
    let _admin = setup_admin(t.router()).await;
    let token = user_token(t.router()).await;

    let (status, json) = put_auth(
        t.router(),
        "/api/tracks/1/lyrics",
        r#"{"lyrics":"x"}"#,
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{json}");
    assert_eq!(json["detail"], "Admin access required");
}

#[tokio::test]
async fn lyrics_put_missing_track_returns_404() {
    let t = test_app().await;
    let token = setup_admin(t.router()).await;

    let (status, json) = put_auth(
        t.router(),
        "/api/tracks/999/lyrics",
        r#"{"lyrics":"x"}"#,
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{json}");
    assert_eq!(json["detail"], "Track not found");
}

#[tokio::test]
async fn lyrics_put_writes_db_and_lrc_sidecar() {
    let t = test_app().await;
    let token = setup_admin(t.router()).await;

    // Track row pointing into the temp music dir (file itself needn't exist —
    // the sidecar write creates the `.lrc` next to it).
    let file_path = t.music_dir.join("lyric-test.mp3");
    let result =
        sqlx::query("INSERT INTO tracks (file_path, title, artist, album) VALUES (?, ?, ?, ?)")
            .bind(file_path.to_string_lossy().to_string())
            .bind("Lyric Song")
            .bind("Someone")
            .bind("Album")
            .execute(&t.pool)
            .await
            .expect("insert track");
    let track_id = result.last_insert_rowid();

    let (status, json) = put_auth(
        t.router(),
        &format!("/api/tracks/{track_id}/lyrics"),
        r#"{"lyrics":"[00:01.00] hello"}"#,
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["ok"], true);

    // DB row updated…
    let (lyrics,): (Option<String>,) = sqlx::query_as("SELECT lyrics FROM tracks WHERE id = ?")
        .bind(track_id)
        .fetch_one(&t.pool)
        .await
        .expect("select");
    assert_eq!(lyrics.as_deref(), Some("[00:01.00] hello"));

    // …and the companion `.lrc` sidecar (Python `_save_lyrics_to_track`).
    let lrc = t.music_dir.join("lyric-test.lrc");
    let sidecar = std::fs::read_to_string(&lrc).expect("lrc sidecar written");
    assert_eq!(sidecar, "[00:01.00] hello");
}

// ── Pages (Python test_index_page / setup / admin) ───────────────────────────

#[tokio::test]
async fn index_page_is_html() {
    let t = test_app().await;
    let (status, headers, body) = get_raw(t.router(), "/").await;
    assert_eq!(status, StatusCode::OK);
    let ct = headers.get("content-type").unwrap().to_str().unwrap();
    assert!(ct.contains("text/html"), "content-type was {ct}");
    let html = String::from_utf8_lossy(&body);
    assert!(html.contains("<html"), "index.html body looks wrong");
}

#[tokio::test]
async fn setup_page_is_html_when_no_admin() {
    let t = test_app().await;
    let (status, headers, _) = get_raw(t.router(), "/setup").await;
    assert_eq!(status, StatusCode::OK);
    let ct = headers.get("content-type").unwrap().to_str().unwrap();
    assert!(ct.contains("text/html"), "content-type was {ct}");
}

#[tokio::test]
async fn setup_page_redirects_when_admin_exists() {
    let t = test_app().await;
    let _token = setup_admin(t.router()).await;
    let (status, _, body) = get_raw(t.router(), "/setup").await;
    assert_eq!(status, StatusCode::OK);
    let html = String::from_utf8_lossy(&body);
    assert!(
        html.contains("window.location.href='/'"),
        "expected redirect snippet, got: {html}"
    );
}

#[tokio::test]
async fn admin_page_is_html() {
    let t = test_app().await;
    let (status, headers, _) = get_raw(t.router(), "/admin").await;
    assert_eq!(status, StatusCode::OK);
    let ct = headers.get("content-type").unwrap().to_str().unwrap();
    assert!(ct.contains("text/html"), "content-type was {ct}");
}

#[tokio::test]
async fn shared_pages_are_html() {
    let t = test_app().await;
    for uri in ["/s/some-token", "/a/some-token"] {
        let (status, headers, _) = get_raw(t.router(), uri).await;
        assert_eq!(status, StatusCode::OK, "uri {uri}");
        let ct = headers.get("content-type").unwrap().to_str().unwrap();
        assert!(ct.contains("text/html"), "uri {uri} content-type was {ct}");
    }
}

#[tokio::test]
async fn shared_track_page_404_when_missing() {
    let t = test_app().await;
    let (status, headers, body) = get_raw(t.router(), "/track/999").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let ct = headers.get("content-type").unwrap().to_str().unwrap();
    assert!(ct.contains("text/html"));
    let html = String::from_utf8_lossy(&body);
    assert!(html.contains("Track not found"));
}

#[tokio::test]
async fn now_playing_returns_null_fields_when_empty() {
    let t = test_app().await;
    let (status, json) = get(t.router(), "/api/player/now-playing").await;
    assert_eq!(status, StatusCode::OK);
    assert!(json["id"].is_null());
    assert!(json["title"].is_null());
}

// ── Static files (Python test_static_files) ──────────────────────────────────

#[tokio::test]
async fn static_logo_served() {
    let t = test_app().await;
    let (status, headers, body) = get_raw(t.router(), "/static/logo.png").await;
    assert_eq!(status, StatusCode::OK);
    let ct = headers.get("content-type").unwrap().to_str().unwrap();
    assert!(ct.contains("image/png"), "content-type was {ct}");
    assert!(!body.is_empty());
}

// ── Security headers layer ───────────────────────────────────────────────────

#[tokio::test]
async fn security_headers_present() {
    let t = test_app().await;
    let (status, headers, _) = get_raw(t.router(), "/health").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get("x-content-type-options").unwrap(), "nosniff");
    assert_eq!(headers.get("x-frame-options").unwrap(), "DENY");
    assert!(headers.contains_key("content-security-policy"));
    assert!(headers.contains_key("referrer-policy"));
    assert!(headers.contains_key("permissions-policy"));
}

// ── Phase 5: album identity ─────────────────────────────────────────────────

/// Insert a track row with full identity fields; returns its id.
async fn insert_full_track(
    pool: &sqlx::SqlitePool,
    title: &str,
    artist: &str,
    album: &str,
    album_artist: Option<&str>,
) -> i64 {
    // `tracks.file_path` is UNIQUE — give each fixture its own path.
    let (n,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM tracks")
        .fetch_one(pool)
        .await
        .expect("count");
    let result = sqlx::query(
        "INSERT INTO tracks (file_path, title, artist, album, album_artist, duration)
         VALUES (?, ?, ?, ?, ?, 100.0)",
    )
    .bind(format!("/music/{n}-{title}.mp3"))
    .bind(title)
    .bind(artist)
    .bind(album)
    .bind(album_artist)
    .execute(pool)
    .await
    .expect("insert track");
    result.last_insert_rowid()
}

/// Two unrelated artists shipping an album with the same title must stay two
/// albums (the port used to `GROUP BY album` alone and merged them).
#[tokio::test]
async fn albums_with_same_name_but_different_artists_stay_separate() {
    let t = test_app().await;
    insert_full_track(&t.pool, "One", "Alpha", "Greatest Hits", None).await;
    insert_full_track(&t.pool, "Two", "Beta", "Greatest Hits", None).await;

    let (status, json) = get(t.router(), "/api/albums").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json.as_array().expect("array").len(), 2, "{json}");

    // Grouped editions merge by (base name, artist) — still two groups.
    let (status, grouped) = get(t.router(), "/api/albums?grouped=true").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(grouped.as_array().expect("array").len(), 2, "{grouped}");
}

/// `/api/albums/tracks` must honor `artist`: without it you get every album
/// sharing the name, with it only that artist's album.
#[tokio::test]
async fn album_tracks_filters_by_artist() {
    let t = test_app().await;
    insert_full_track(&t.pool, "One", "Alpha", "Greatest Hits", None).await;
    insert_full_track(&t.pool, "Two", "Beta", "Greatest Hits", None).await;

    let (status, all) = get(t.router(), "/api/albums/tracks?album=Greatest%20Hits").await;
    assert_eq!(status, StatusCode::OK, "{all}");
    assert_eq!(all.as_array().expect("array").len(), 2, "{all}");

    let (status, only) = get(
        t.router(),
        "/api/albums/tracks?album=Greatest%20Hits&artist=Alpha",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{only}");
    let arr = only.as_array().expect("array");
    assert_eq!(arr.len(), 1, "{only}");
    assert_eq!(arr[0]["title"], "One");
}

/// `album_artist` wins over the per-track artist in the identity key, so a
/// compilation's tracks collapse to one album card.
#[tokio::test]
async fn album_artist_outranks_track_artist_in_grouping() {
    let t = test_app().await;
    insert_full_track(&t.pool, "A", "Guest One", "Now", Some("Various Artists")).await;
    insert_full_track(&t.pool, "B", "Guest Two", "Now", Some("Various Artists")).await;

    let (status, json) = get(t.router(), "/api/albums").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let arr = json.as_array().expect("array");
    assert_eq!(arr.len(), 1, "compilation split into {arr:?}");
    assert_eq!(arr[0]["artist"], "Various Artists");
    assert_eq!(arr[0]["track_count"], 2);
}

/// `/api/artists` groups on the same COALESCE key it orders by (a bare
/// `GROUP BY artist` with `ORDER BY` the alias used to mismatch).
#[tokio::test]
async fn artists_group_by_the_same_key_they_order_by() {
    let t = test_app().await;
    insert_full_track(&t.pool, "A", "Guest One", "Now", Some("Various Artists")).await;
    insert_full_track(&t.pool, "B", "Guest Two", "Now", Some("Various Artists")).await;
    insert_full_track(&t.pool, "C", "Solo", "Other", None).await;

    let (status, json) = get(t.router(), "/api/artists").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let arr = json.as_array().expect("array");
    assert_eq!(arr.len(), 2, "{json}");
    let va = arr
        .iter()
        .find(|a| a["artist"] == "Various Artists")
        .expect("VA");
    assert_eq!(va["track_count"], 2);
    assert_eq!(va["album_count"], 1);
}

// ── Phase 5: list_tracks paging / search ────────────────────────────────────

/// `total` must count the *matching* rows, not the whole library.
#[tokio::test]
async fn tracks_search_reports_matching_total() {
    let t = test_app().await;
    insert_full_track(&t.pool, "Needle One", "Alpha", "A", None).await;
    insert_full_track(&t.pool, "Needle Two", "Alpha", "A", None).await;
    insert_full_track(&t.pool, "Hay", "Beta", "B", None).await;

    let (status, json) = get(t.router(), "/api/tracks?search=Needle&limit=10").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["total"], 2, "library has 3 rows: {json}");
    assert_eq!(json["tracks"].as_array().expect("array").len(), 2);

    // Paging: second page is empty but total still reports the match count.
    let (status, json) = get(t.router(), "/api/tracks?search=Needle&limit=1&offset=1").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["total"], 2);
    assert_eq!(json["tracks"].as_array().expect("array").len(), 1);
}

/// Oversized/negative paging inputs are clamped instead of reaching SQLite.
#[tokio::test]
async fn tracks_limit_and_offset_are_clamped() {
    let t = test_app().await;
    insert_full_track(&t.pool, "One", "Alpha", "A", None).await;

    // A huge limit is capped (still an envelope with the cap echoed back).
    let (status, json) = get(t.router(), "/api/tracks?limit=999999999").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["limit"], 10_000);

    // A negative offset reaches SQLite as-is unless clamped to 0.
    let (status, json) = get(t.router(), "/api/tracks?limit=10&offset=-5").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["offset"], 0);
    assert_eq!(json["tracks"].as_array().expect("array").len(), 1);
}

// ── Phase 5: get_similar ────────────────────────────────────────────────────

/// `genre IS ?` matched *every* genre-less track whenever the source track
/// was also genre-less — similar returned a random slice of the library.
#[tokio::test]
async fn similar_does_not_match_every_genreless_track() {
    let t = test_app().await;
    let src = insert_full_track(&t.pool, "Source", "Alpha", "A", None).await;
    // Same artist → legitimately similar.
    insert_full_track(&t.pool, "Sibling", "Alpha", "A", None).await;
    // Unrelated, also genre-less → must NOT come back.
    insert_full_track(&t.pool, "Stranger", "Beta", "B", None).await;

    let (status, json) = get(t.router(), &format!("/api/tracks/{src}/similar")).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let titles: Vec<&str> = json
        .as_array()
        .expect("array")
        .iter()
        .map(|t| t["title"].as_str().unwrap_or(""))
        .collect();
    assert!(titles.contains(&"Sibling"), "{titles:?}");
    assert!(!titles.contains(&"Stranger"), "{titles:?}");
}

/// `LIMIT -1` means "no limit" in SQLite — a crafted `?limit=` used to dump
/// the whole library.
#[tokio::test]
async fn similar_limit_is_clamped() {
    let t = test_app().await;
    let src = insert_full_track(&t.pool, "Source", "Alpha", "A", None).await;
    for i in 0..5 {
        insert_full_track(&t.pool, &format!("Sib{i}"), "Alpha", "A", None).await;
    }

    // Negative limit → clamped to 0 → no rows (was: the entire library).
    let (status, json) = get(t.router(), &format!("/api/tracks/{src}/similar?limit=-1")).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json.as_array().expect("array").len(), 0, "{json}");

    // Absurdly large limit → capped at MAX_SIMILAR_LIMIT, no error.
    let (status, json) = get(
        t.router(),
        &format!("/api/tracks/{src}/similar?limit=999999"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert!(json.as_array().expect("array").len() <= 6);
}

// ── Phase 5: per-user play history ──────────────────────────────────────────

/// Two users' "recently played" feeds must not bleed into each other.
#[tokio::test]
async fn recently_played_is_scoped_per_user() {
    let t = test_app().await;
    let admin = setup_admin(t.router()).await;
    let bob = user_token(t.router()).await;

    let mine = insert_full_track(&t.pool, "Mine", "Alpha", "A", None).await;
    let theirs = insert_full_track(&t.pool, "Theirs", "Beta", "B", None).await;

    // Bob plays "Theirs", the admin plays "Mine" (both authenticated).
    let (status, _) = post_auth_json(t.router(), &format!("/api/play/{theirs}"), &bob).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = post_auth_json(t.router(), &format!("/api/play/{mine}"), &admin).await;
    assert_eq!(status, StatusCode::OK);

    let (status, json) = get_auth(t.router(), "/api/home", &bob).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let titles: Vec<&str> = json["recently_played"]
        .as_array()
        .expect("array")
        .iter()
        .map(|t| t["title"].as_str().unwrap_or(""))
        .collect();
    assert_eq!(titles, vec!["Theirs"], "bob's feed: {json}");

    let (status, json) = get_auth(t.router(), "/api/home", &admin).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let titles: Vec<&str> = json["recently_played"]
        .as_array()
        .expect("array")
        .iter()
        .map(|t| t["title"].as_str().unwrap_or(""))
        .collect();
    assert_eq!(titles, vec!["Mine"], "admin's feed: {json}");

    // Pre-migration style rows (NULL user_id) belong to nobody.
    sqlx::query("INSERT INTO play_history (track_id, user_id) VALUES (?, NULL)")
        .bind(mine)
        .execute(&t.pool)
        .await
        .unwrap();
    let (status, json) = get_auth(t.router(), "/api/home", &bob).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["recently_played"].as_array().expect("array").len(), 1);
}

/// Anonymous plays still increment the counter but stay unattributed.
#[tokio::test]
async fn anonymous_play_leaves_user_id_null() {
    let t = test_app().await;
    let tid = insert_full_track(&t.pool, "Solo", "Alpha", "A", None).await;

    let (status, json) = post_json(t.router(), &format!("/api/play/{tid}"), "").await;
    assert_eq!(status, StatusCode::OK, "{json}");

    let (user_id,): (Option<i64>,) =
        sqlx::query_as("SELECT user_id FROM play_history WHERE track_id = ?")
            .bind(tid)
            .fetch_one(&t.pool)
            .await
            .unwrap();
    assert_eq!(user_id, None);
    let (plays,): (i64,) = sqlx::query_as("SELECT play_count FROM tracks WHERE id = ?")
        .bind(tid)
        .fetch_one(&t.pool)
        .await
        .unwrap();
    assert_eq!(plays, 1);
}

// ── Phase 5: duplicates single pass ─────────────────────────────────────────

/// The rewritten grouping must reproduce the old SQL semantics: same title +
/// same artist + durations within 2 s, each unordered pair reported once.
#[tokio::test]
async fn duplicates_group_by_title_artist_and_duration() {
    let t = test_app().await;
    let a = insert_full_track(&t.pool, "Dup", "Alpha", "A", None).await;
    let b = insert_full_track(&t.pool, "Dup", "Alpha", "A", None).await;
    // Same title/artist but 60 s apart → not a duplicate.
    sqlx::query("UPDATE tracks SET duration = 160.0 WHERE id = ?")
        .bind(b)
        .execute(&t.pool)
        .await
        .unwrap();
    // Same title, different artist → not a duplicate.
    insert_full_track(&t.pool, "Dup", "Beta", "B", None).await;

    let (status, json) = get(t.router(), "/api/duplicates").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json, serde_json::json!([]), "{json}");

    // Now make them match: same artist, durations 1 s apart.
    sqlx::query("UPDATE tracks SET artist = 'Alpha', album = 'A', duration = 100.0 WHERE id = ?")
        .bind(b)
        .execute(&t.pool)
        .await
        .unwrap();
    let (status, json) = get(t.router(), "/api/duplicates").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let arr = json.as_array().expect("array");
    assert_eq!(arr.len(), 1, "expected one pair, got {json}");
    let ids: Vec<i64> = vec![
        arr[0]["id1"].as_i64().unwrap(),
        arr[0]["id2"].as_i64().unwrap(),
    ];
    assert!(ids.contains(&a) && ids.contains(&b));
    assert!(arr[0]["file1"].is_string());
    assert!(arr[0]["file2"].is_string());
}

// ── Phase 5: lyrics scan job status ─────────────────────────────────────────

#[tokio::test]
async fn lyrics_scan_status_is_admin_only_and_reports_idle() {
    let t = test_app().await;
    let admin = setup_admin(t.router()).await;
    let bob = user_token(t.router()).await;

    let (status, _) = get(t.router(), "/api/admin/lyrics/scan-status").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = get_auth(t.router(), "/api/admin/lyrics/scan-status", &bob).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, json) = get_auth(t.router(), "/api/admin/lyrics/scan-status", &admin).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["status"], "idle");
    assert_eq!(json["running"], false);
}

/// POST /scan-all returns immediately with a job shape (background task).
#[tokio::test]
async fn lyrics_scan_all_returns_job_status() {
    let t = test_app().await;
    let admin = setup_admin(t.router()).await;

    let (status, json) = post_auth_json(t.router(), "/api/admin/lyrics/scan-all", &admin).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert!(json["status"].is_string(), "{json}");

    // Empty library: the job reports itself finished rather than leaving the
    // UI polling an already-complete job.
    let (status, json) = get_auth(t.router(), "/api/admin/lyrics/scan-status", &admin).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["done"], true, "{json}");
    assert_eq!(json["scanned"], 0, "{json}");
}

/// POST JSON with a `token` header (local to this file — Phase 5 tests).
async fn post_auth_json(
    app: &axum::Router,
    uri: &str,
    token: &str,
) -> (StatusCode, serde_json::Value) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(uri)
                .header("token", token)
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, json)
}
