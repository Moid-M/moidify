mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{setup_admin, test_app};
use http_body_util::BodyExt;
use tower::ServiceExt;

/// Raw GET returning status + headers + body bytes.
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

/// Raw GET with a Range header.
async fn get_range(
    app: &axum::Router,
    uri: &str,
    range: &str,
) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(uri)
                .header("range", range)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, headers, bytes.to_vec())
}

/// Insert a track row pointing at `file_path` and return its id.
async fn insert_track(pool: &sqlx::SqlitePool, file_path: &str) -> i64 {
    // last_insert_rowid() is per-connection — use the execute result instead.
    let result =
        sqlx::query("INSERT INTO tracks (file_path, title, artist, album) VALUES (?, ?, ?, ?)")
            .bind(file_path)
            .bind("Test Title")
            .bind("Test Artist")
            .bind("Test Album")
            .execute(pool)
            .await
            .expect("insert track");
    result.last_insert_rowid()
}

// ── Stream: missing rows / files / path safety ──────────────────────────────

#[tokio::test]
async fn stream_missing_track_404() {
    let t = test_app().await;
    let (status, _, body) = get_raw(t.router(), "/api/stream/999?quality=original").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["detail"], "Track not found");
}

#[tokio::test]
async fn stream_missing_file_404() {
    let t = test_app().await;
    let ghost = t.music_dir.join("does-not-exist.mp3");
    let id = insert_track(&t.pool, ghost.to_str().unwrap()).await;
    let (status, _, body) =
        get_raw(t.router(), &format!("/api/stream/{id}?quality=original")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["detail"], "File not found on disk");
}

#[tokio::test]
async fn stream_outside_music_dir_403() {
    let t = test_app().await;
    // Real file, but outside the temp music dir (path traversal / escape).
    let outside = std::env::temp_dir().join("moidify-escape-test.mp3");
    std::fs::write(&outside, b"ID3 outside").unwrap();
    let id = insert_track(&t.pool, outside.to_str().unwrap()).await;

    let (status, _, body) =
        get_raw(t.router(), &format!("/api/stream/{id}?quality=original")).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["detail"], "Forbidden");

    let _ = std::fs::remove_file(&outside);
}

#[tokio::test]
async fn stream_traversal_dotdot_403() {
    let t = test_app().await;
    // file_path that canonicalizes outside music dir via ..
    let sneaky = t.music_dir.join("../escape.mp3");
    std::fs::write(
        sneaky.canonicalize().unwrap_or_else(|_| {
            let p = t.music_dir.parent().unwrap().join("escape.mp3");
            std::fs::write(&p, b"x").unwrap();
            p
        }),
        b"x",
    )
    .ok();
    // Ensure the file exists at the canonical location
    let outside = t.music_dir.parent().unwrap().join("escape.mp3");
    if !outside.exists() {
        std::fs::write(&outside, b"x").unwrap();
    }
    let id = insert_track(&t.pool, sneaky.to_str().unwrap()).await;

    let (status, _, _) = get_raw(t.router(), &format!("/api/stream/{id}?quality=original")).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let _ = std::fs::remove_file(&outside);
}

// ── Stream: happy paths ─────────────────────────────────────────────────────

#[tokio::test]
async fn stream_original_serves_file_without_auth() {
    let t = test_app().await;
    let file = t.music_dir.join("song.mp3");
    // Minimal bytes — content doesn't matter for ServeFile.
    std::fs::write(&file, b"ID3\x03\x00\x00\x00\x00\x00\x00fake-mp3-bytes").unwrap();
    let id = insert_track(&t.pool, file.to_str().unwrap()).await;

    // No token header — anonymous by design.
    let (status, headers, body) =
        get_raw(t.router(), &format!("/api/stream/{id}?quality=original")).await;
    assert_eq!(status, StatusCode::OK);
    let ct = headers.get("content-type").unwrap().to_str().unwrap();
    assert_eq!(ct, "audio/mpeg");
    assert_eq!(
        headers.get("accept-ranges").unwrap(),
        "bytes",
        "ServeFile must advertise Range support"
    );
    assert_eq!(body, b"ID3\x03\x00\x00\x00\x00\x00\x00fake-mp3-bytes");
}

#[tokio::test]
async fn stream_original_supports_range_requests() {
    let t = test_app().await;
    let file = t.music_dir.join("ranged.flac");
    std::fs::write(&file, b"0123456789ABCDEF").unwrap();
    let id = insert_track(&t.pool, file.to_str().unwrap()).await;

    let (status, headers, body) = get_range(
        t.router(),
        &format!("/api/stream/{id}?quality=original"),
        "bytes=0-3",
    )
    .await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(headers.get("content-range").unwrap(), "bytes 0-3/16");
    assert_eq!(body, b"0123");
}

#[tokio::test]
async fn stream_high_quality_transcodes_with_header_when_ffmpeg_present() {
    let t = test_app().await;
    let file = t.music_dir.join("t.ogg");
    // Tiny valid-ish file; ffmpeg may fail → fallback still returns 200.
    std::fs::write(&file, b"OggS\x00\x02").unwrap();
    let id = insert_track(&t.pool, file.to_str().unwrap()).await;

    let (status, headers, _) = get_raw(t.router(), &format!("/api/stream/{id}?quality=high")).await;
    assert_eq!(status, StatusCode::OK);

    let ffmpeg = std::process::Command::new("which")
        .arg("ffmpeg")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if ffmpeg {
        let xt = headers.get("x-transcoded").unwrap().to_str().unwrap();
        assert_eq!(xt, "high");
        let ct = headers.get("content-type").unwrap().to_str().unwrap();
        assert_eq!(ct, "audio/ogg");
        assert_eq!(headers.get("cache-control").unwrap(), "no-cache");
        assert_eq!(headers.get("content-disposition").unwrap(), "inline");
    } else {
        // No ffmpeg: plain file fallback, no transcode marker (Python parity).
        assert!(headers.get("x-transcoded").is_none());
    }
}

#[tokio::test]
async fn stream_quality_original_never_sets_transcoded_header() {
    let t = test_app().await;
    let file = t.music_dir.join("orig.mp3");
    std::fs::write(&file, b"ID3orig").unwrap();
    let id = insert_track(&t.pool, file.to_str().unwrap()).await;

    let (status, headers, _) =
        get_raw(t.router(), &format!("/api/stream/{id}?quality=original")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers.get("x-transcoded").is_none());
}

#[tokio::test]
async fn stream_default_quality_is_high() {
    let t = test_app().await;
    let file = t.music_dir.join("default.mp3");
    std::fs::write(&file, b"ID3def").unwrap();
    let id = insert_track(&t.pool, file.to_str().unwrap()).await;

    // No ?quality= → Python defaults to "high".
    let (status, headers, _) = get_raw(t.router(), &format!("/api/stream/{id}")).await;
    assert_eq!(status, StatusCode::OK);
    let ffmpeg = std::process::Command::new("which")
        .arg("ffmpeg")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if ffmpeg {
        assert_eq!(headers.get("x-transcoded").unwrap(), "high");
    }
}

// ── Cover ────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn cover_missing_track_falls_back_to_placeholder() {
    let t = test_app().await;
    let (status, headers, body) = get_raw(t.router(), "/api/cover/999").await;
    assert_eq!(status, StatusCode::OK);
    let ct = headers.get("content-type").unwrap().to_str().unwrap();
    assert_eq!(ct, "image/svg+xml");
    assert_eq!(
        headers.get("cache-control").unwrap(),
        "public, max-age=3600"
    );
    let svg = String::from_utf8_lossy(&body);
    assert!(svg.contains("<svg"), "expected placeholder SVG");
}

#[tokio::test]
async fn cover_by_track_id_fallback() {
    let t = test_app().await;
    let id = insert_track(&t.pool, "/nonexistent/cover-owner.mp3").await;
    let png = t.covers_dir.join(format!("{id}.png"));
    std::fs::write(&png, b"\x89PNG-fake").unwrap();

    let (status, headers, body) = get_raw(t.router(), &format!("/api/cover/{id}")).await;
    assert_eq!(status, StatusCode::OK);
    let ct = headers.get("content-type").unwrap().to_str().unwrap();
    assert_eq!(ct, "image/png");
    assert_eq!(
        headers.get("cache-control").unwrap(),
        "public, max-age=86400"
    );
    assert_eq!(body, b"\x89PNG-fake");
}

#[tokio::test]
async fn cover_by_cover_hash_wins_over_track_id() {
    let t = test_app().await;
    let id = insert_track(&t.pool, "/nonexistent/hash-owner.mp3").await;
    sqlx::query("UPDATE tracks SET cover_hash = ? WHERE id = ?")
        .bind("abc123hash")
        .bind(id)
        .execute(&t.pool)
        .await
        .unwrap();

    // Both files exist; hash file must win.
    std::fs::write(t.covers_dir.join("abc123hash.jpg"), b"HASH-JPG").unwrap();
    std::fs::write(t.covers_dir.join(format!("{id}.png")), b"ID-PNG").unwrap();

    let (status, headers, body) = get_raw(t.router(), &format!("/api/cover/{id}")).await;
    assert_eq!(status, StatusCode::OK);
    let ct = headers.get("content-type").unwrap().to_str().unwrap();
    assert_eq!(ct, "image/jpeg");
    assert_eq!(body, b"HASH-JPG");
}

#[tokio::test]
async fn cover_hash_missing_file_falls_back_to_track_id() {
    let t = test_app().await;
    let id = insert_track(&t.pool, "/nonexistent/partial.mp3").await;
    sqlx::query("UPDATE tracks SET cover_hash = ? WHERE id = ?")
        .bind("no-such-hash")
        .bind(id)
        .execute(&t.pool)
        .await
        .unwrap();
    std::fs::write(t.covers_dir.join(format!("{id}.webp")), b"WEBP").unwrap();

    let (status, _, body) = get_raw(t.router(), &format!("/api/cover/{id}")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"WEBP");
}

// ── Zip downloads ────────────────────────────────────────────────────────────

/// Raw GET with the token header.
async fn get_header_token(
    app: &axum::Router,
    uri: &str,
    token: &str,
) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(uri)
                .header("token", token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, headers, bytes.to_vec())
}

/// Raw GET with `?token=` — the `<a href>` download path (links cannot send
/// request headers).
async fn get_query_token(
    app: &axum::Router,
    uri: &str,
    token: &str,
) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let sep = if uri.contains('?') { '&' } else { '?' };
    let with_token = format!("{uri}{sep}token={token}");
    get_raw(app, &with_token).await
}

/// Write `name` into the music dir and insert a matching track row.
async fn add_track(t: &common::TestApp, name: &str, track_no: Option<i64>) -> i64 {
    let path = t.music_dir.join(name);
    std::fs::write(&path, b"ID3 fake audio bytes").unwrap();
    let result = sqlx::query(
        "INSERT INTO tracks (file_path, title, artist, album, track_number) VALUES (?, ?, ?, ?, ?)",
    )
    .bind(path.to_string_lossy().to_string())
    .bind("Test Title")
    .bind("Test Artist")
    .bind("Test Album")
    .bind(track_no)
    .execute(&t.pool)
    .await
    .expect("insert track");
    result.last_insert_rowid()
}

/// Entry names inside a zip response body.
fn zip_entry_names(bytes: &[u8]) -> Vec<String> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).expect("valid zip");
    (0..archive.len())
        .map(|i| archive.by_index(i).unwrap().name().to_string())
        .collect()
}

#[tokio::test]
async fn download_requires_auth() {
    let t = test_app().await;
    for uri in [
        "/api/download/album?album=Test%20Album",
        "/api/download/tracks-zip?ids=1",
        "/api/download/track-zip/1",
        "/api/download/playlist/1",
    ] {
        let (status, _, bytes) = get_raw(t.router(), uri).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri}");
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(json["detail"], "Authentication required", "{uri}");
    }

    // A bogus token is just as rejected.
    let (status, _, _) =
        get_query_token(t.router(), "/api/download/track-zip/1", "not-a-real-token").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn download_album_zip_via_query_token() {
    let t = test_app().await;
    let token = setup_admin(t.router()).await;
    add_track(&t, "one.mp3", Some(1)).await;
    add_track(&t, "two.mp3", Some(2)).await;

    let (status, headers, bytes) = get_query_token(
        t.router(),
        "/api/download/album?album=Test%20Album&artist=Test%20Artist",
        &token,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    assert_eq!(headers["content-type"], "application/zip");
    assert!(headers["content-disposition"]
        .to_str()
        .unwrap()
        .contains("filename=\"Test Album_Test Artist.zip\""));
    assert!(bytes.starts_with(b"PK"), "zip magic");
    assert_eq!(
        zip_entry_names(&bytes),
        vec!["01 - Test Title.mp3", "02 - Test Title.mp3"]
    );
}

#[tokio::test]
async fn download_album_zip_404_when_empty() {
    let t = test_app().await;
    let token = setup_admin(t.router()).await;
    let (status, _, bytes) =
        get_query_token(t.router(), "/api/download/album?album=Nope", &token).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(json["detail"], "No tracks found for this album");
}

#[tokio::test]
async fn download_track_zip_single_entry_via_header_token() {
    let t = test_app().await;
    let token = setup_admin(t.router()).await;
    let id = add_track(&t, "song.mp3", None).await;

    let (status, headers, bytes) =
        get_header_token(t.router(), &format!("/api/download/track-zip/{id}"), &token).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    assert_eq!(headers["content-type"], "application/zip");
    assert!(headers["content-disposition"]
        .to_str()
        .unwrap()
        .contains("filename=\"Test Title.zip\""));
    assert_eq!(zip_entry_names(&bytes), vec!["Test Title.mp3"]);
}

#[tokio::test]
async fn download_track_zip_404_missing_file() {
    let t = test_app().await;
    let token = setup_admin(t.router()).await;
    let ghost = t.music_dir.join("ghost.mp3"); // never written to disk
    let result = sqlx::query("INSERT INTO tracks (file_path, title) VALUES (?, ?)")
        .bind(ghost.to_string_lossy().to_string())
        .bind("Ghost")
        .execute(&t.pool)
        .await
        .unwrap();
    let id = result.last_insert_rowid();

    let (status, _, bytes) =
        get_header_token(t.router(), &format!("/api/download/track-zip/{id}"), &token).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(json["detail"], "File not found on disk");
}

#[tokio::test]
async fn download_track_zip_403_outside_music_dir() {
    let t = test_app().await;
    let token = setup_admin(t.router()).await;
    let outside = std::env::temp_dir().join("moidify-dl-escape.mp3");
    std::fs::write(&outside, b"ID3 outside").unwrap();
    let id = insert_track(&t.pool, outside.to_str().unwrap()).await;

    let (status, _, bytes) =
        get_header_token(t.router(), &format!("/api/download/track-zip/{id}"), &token).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(json["detail"], "Forbidden");

    let _ = std::fs::remove_file(&outside);
}

#[tokio::test]
async fn download_tracks_zip_by_ids() {
    let t = test_app().await;
    let token = setup_admin(t.router()).await;
    let a = add_track(&t, "a.mp3", Some(1)).await;
    let b = add_track(&t, "b.mp3", Some(2)).await;

    let (status, _, bytes) = get_query_token(
        t.router(),
        &format!("/api/download/tracks-zip?ids={a},{b}"),
        &token,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    assert_eq!(zip_entry_names(&bytes).len(), 2);

    // No valid IDs → 400; only unknown IDs → 404 (Python parity).
    let (status, _, bytes) =
        get_query_token(t.router(), "/api/download/tracks-zip?ids=abc,xyz", &token).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(json["detail"], "No valid track IDs");

    let (status, _, bytes) =
        get_query_token(t.router(), "/api/download/tracks-zip?ids=999999", &token).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(json["detail"], "No tracks found");
}

#[tokio::test]
async fn download_playlist_zip() {
    let t = test_app().await;
    let token = setup_admin(t.router()).await;
    let tid = add_track(&t, "pl.mp3", Some(1)).await;
    let (uid,): (i64,) = sqlx::query_as("SELECT id FROM users LIMIT 1")
        .fetch_one(&t.pool)
        .await
        .unwrap();

    let result = sqlx::query("INSERT INTO playlists (name, user_id) VALUES (?, ?)")
        .bind("Road Trip")
        .bind(uid)
        .execute(&t.pool)
        .await
        .unwrap();
    let pid = result.last_insert_rowid();
    sqlx::query("INSERT INTO playlist_tracks (playlist_id, track_id, position) VALUES (?, ?, 0)")
        .bind(pid)
        .bind(tid)
        .execute(&t.pool)
        .await
        .unwrap();

    let (status, headers, bytes) =
        get_query_token(t.router(), &format!("/api/download/playlist/{pid}"), &token).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    assert!(headers["content-disposition"]
        .to_str()
        .unwrap()
        .contains("filename=\"Road Trip.zip\""));
    assert_eq!(zip_entry_names(&bytes), vec!["01 - Test Title.mp3"]);

    // Playlist with no tracks → 404 (Python parity).
    let result = sqlx::query("INSERT INTO playlists (name, user_id) VALUES (?, ?)")
        .bind("Empty")
        .bind(uid)
        .execute(&t.pool)
        .await
        .unwrap();
    let empty_pid = result.last_insert_rowid();
    let (status, _, _) = get_query_token(
        t.router(),
        &format!("/api/download/playlist/{empty_pid}"),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn download_zip_dedupes_identical_arcnames() {
    let t = test_app().await;
    let token = setup_admin(t.router()).await;
    // Two tracks with NULL track_number and the same title → identical
    // arcnames; the zip crate rejects duplicates (Python zipfile allows
    // them), so the server must disambiguate instead of returning 500.
    add_track(&t, "dup1.mp3", None).await;
    add_track(&t, "dup2.mp3", None).await;

    let (status, _, bytes) =
        get_query_token(t.router(), "/api/download/album?album=Test%20Album", &token).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let names = zip_entry_names(&bytes);
    assert_eq!(names.len(), 2);
    assert_ne!(names[0], names[1], "arcnames must be unique: {names:?}");
    assert!(
        names.iter().all(|n| n.starts_with("00 - Test Title")),
        "{names:?}"
    );
}
