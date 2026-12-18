// Import endpoint tests: `import-url`, `import-status`, `import-album`,
// `search-album` — auth, validation, job lifecycle, cap and cleanup.
//
// The queue/poll tests use `*.invalid` URLs (RFC 2606: never resolvable), so
// the spawned worker always ends in `error` regardless of whether yt-dlp,
// ffmpeg or the network are available — the assertions are environment
// independent.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{get, get_auth, post_json, setup_admin, test_app};
use http_body_util::BodyExt;
use tower::ServiceExt;

/// POST JSON with the `token` header (admin endpoints only accept the header).
async fn post_auth(
    app: &axum::Router,
    uri: &str,
    body: &str,
    token: &str,
) -> (StatusCode, serde_json::Value) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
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

/// Poll `import-status/{id}` until the job reports `done`/`error`.
async fn wait_for_job(
    app: &axum::Router,
    token: &str,
    job_id: &str,
    uri_is_album: bool,
) -> serde_json::Value {
    let uri = format!("/api/admin/import-status/{job_id}");
    for _ in 0..600 {
        let (status, job) = get_auth(app, &uri, token).await;
        assert_eq!(status, StatusCode::OK, "status poll failed: {job}");
        // Album jobs always carry the four progress fields (Python L1366).
        if uri_is_album {
            for field in ["total", "current", "current_title", "downloaded"] {
                assert!(job.get(field).is_some(), "album job missing {field}: {job}");
            }
        }
        if matches!(job["status"].as_str(), Some("done" | "error")) {
            return job;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("job {job_id} never finished");
}

#[tokio::test]
async fn import_endpoints_require_admin_token() {
    let app = test_app().await;
    let router = app.router();

    // No token at all (no user exists yet either).
    let (status, _) = post_json(
        router,
        "/api/admin/import-url",
        r#"{"url":"https://x.com"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, _) = post_json(
        router,
        "/api/admin/import-album",
        r#"{"url":"https://x.com","artist":"A","album":"B"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, _) = get(router, "/api/admin/import-status/abc123").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, _) = get(router, "/api/admin/search-album?q=love").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // A non-admin token would401 too, but there is no registration endpoint
    // wired into tests here — the header check above is the Python
    // `_require_admin(token)` gate.
}

#[tokio::test]
async fn import_url_rejects_invalid_urls() {
    let app = test_app().await;
    let token = setup_admin(app.router()).await;

    let (status, json) = post_auth(
        app.router(),
        "/api/admin/import-url",
        r#"{"url":"ftp://example.com/x"}"#,
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        json["detail"],
        "URL scheme 'ftp' not allowed. Only http/https URLs are supported."
    );

    let (status, json) = post_auth(
        app.router(),
        "/api/admin/import-url",
        r#"{"url":"https:///nohost"}"#,
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json["detail"], "Invalid URL: no hostname");

    // No scheme at all → urlparse reports scheme "".
    let (status, json) = post_auth(
        app.router(),
        "/api/admin/import-url",
        r#"{"url":"not a url"}"#,
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        json["detail"]
            .as_str()
            .unwrap()
            .starts_with("URL scheme '' not allowed"),
        "{json}"
    );
}

#[tokio::test]
async fn import_url_queues_job_and_worker_reports_error() {
    let app = test_app().await;
    let token = setup_admin(app.router()).await;

    // `format` omitted → defaults to "mp3" (Python ImportUrlBody).
    let (status, json) = post_auth(
        app.router(),
        "/api/admin/import-url",
        r#"{"url":"https://import-test.invalid/video"}"#,
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["status"], "queued");
    let job_id = json["job_id"].as_str().expect("job_id").to_string();
    assert_eq!(job_id.len(), 12, "uuid4 hex[:12]: {job_id}");
    assert!(job_id.chars().all(|c| c.is_ascii_hexdigit()), "{job_id}");

    // Queued jobs always serialize status/progress/title/error (nulls).
    let (status, job) = get_auth(
        app.router(),
        &format!("/api/admin/import-status/{job_id}"),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(job.get("progress").is_some() && job.get("error").is_some());

    // The worker cannot download from `.invalid` → ends in `error` with a
    // message (yt-dlp's own, or the "not installed" hint).
    let job = wait_for_job(app.router(), &token, &job_id, false).await;
    assert_eq!(job["status"], "error", "{job}");
    assert!(
        !job["error"].as_str().unwrap_or_default().is_empty(),
        "error message missing: {job}"
    );
    assert!(
        job.get("total").is_none(),
        "single-URL jobs must not carry album fields: {job}"
    );
}

#[tokio::test]
async fn import_status_unknown_job_returns_404() {
    let app = test_app().await;
    let token = setup_admin(app.router()).await;

    let (status, json) = get_auth(app.router(), "/api/admin/import-status/nope123", &token).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(json["detail"], "Job not found");
}

#[tokio::test]
async fn import_album_validates_before_queueing() {
    let app = test_app().await;
    let token = setup_admin(app.router()).await;

    // URL (when present) is validated first — Python L1357-1358.
    let (status, json) = post_auth(
        app.router(),
        "/api/admin/import-album",
        r#"{"url":"javascript:alert(1)","artist":"A","album":"B"}"#,
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        json["detail"]
            .as_str()
            .unwrap()
            .starts_with("URL scheme 'javascript'"),
        "{json}"
    );

    // Missing / whitespace-only names → 400 (Python `.strip()` check).
    for body in [
        r#"{"url":"","artist":"","album":"B"}"#,
        r#"{"url":"","artist":"A","album":"  "}"#,
        r#"{"url":"","artist":" ","album":""}"#,
    ] {
        let (status, json) = post_auth(app.router(), "/api/admin/import-album", body, &token).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(json["detail"], "Artist and album name are required");
    }
}

#[tokio::test]
async fn import_album_queues_job_and_worker_reports_error() {
    let app = test_app().await;
    let token = setup_admin(app.router()).await;

    let (status, json) = post_auth(
        app.router(),
        "/api/admin/import-album",
        r#"{"url":"https://import-test.invalid/album","artist":"Test Artist","album":"Test Album","format":"mp3"}"#,
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["status"], "queued");
    let job_id = json["job_id"].as_str().expect("job_id").to_string();

    // Album job title is `f"{artist} - {album}"` from the moment it is
    // enqueued (Python L1367) and the four progress fields are always present.
    let job = wait_for_job(app.router(), &token, &job_id, true).await;
    assert_eq!(job["title"], "Test Artist - Test Album");
    assert_eq!(job["status"], "error", "{job}");
    assert!(
        !job["error"].as_str().unwrap_or_default().is_empty(),
        "error message missing: {job}"
    );
    assert_eq!(job["downloaded"], 0, "{job}");
}

#[tokio::test]
async fn import_job_cap_returns_503() {
    let app = test_app().await;
    let token = setup_admin(app.router()).await;

    // Fill the table with 100 *unfinished* jobs (cleanup won't touch them).
    {
        let mut jobs = app.state.download_jobs.lock().await;
        for i in 0..100 {
            jobs.push((format!("q{i:03}"), moidify::state::DownloadJob::single()));
        }
        assert_eq!(jobs.len(), 100);
    }

    let (status, json) = post_auth(
        app.router(),
        "/api/admin/import-url",
        r#"{"url":"https://import-test.invalid/x"}"#,
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{json}");
    assert_eq!(
        json["detail"],
        "Too many download jobs. Wait for some to complete."
    );

    // The same cap applies to album imports.
    let (status, json) = post_auth(
        app.router(),
        "/api/admin/import-album",
        r#"{"url":"https://import-test.invalid/a","artist":"A","album":"B"}"#,
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{json}");
}

#[tokio::test]
async fn import_cleanup_keeps_last_50_finished_jobs() {
    let app = test_app().await;
    let token = setup_admin(app.router()).await;

    // 60 finished (oldest first) + 40 running = the 100-job table.
    {
        let mut jobs = app.state.download_jobs.lock().await;
        for i in 0..60 {
            let mut j = moidify::state::DownloadJob::single();
            j.status = if i % 2 == 0 { "done" } else { "error" }.to_string();
            jobs.push((format!("f{i:03}"), j));
        }
        for i in 0..40 {
            jobs.push((format!("r{i:03}"), moidify::state::DownloadJob::single()));
        }
        assert_eq!(jobs.len(), 100);
    }

    // Enqueue → cleanup drops the 10 oldest finished jobs before the cap
    // check, so this one fits (Python L1334 before L1337).
    let (status, json) = post_auth(
        app.router(),
        "/api/admin/import-url",
        r#"{"url":"https://import-test.invalid/cleanup"}"#,
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let new_id = json["job_id"].as_str().expect("job_id");

    let jobs = app.state.download_jobs.lock().await;
    assert_eq!(jobs.len(), 91, "100 - 10 dropped + 1 new");
    let ids: Vec<&str> = jobs.iter().map(|(id, _)| id.as_str()).collect();
    // The 10 oldest *finished* jobs are gone; running jobs survive.
    assert!(!ids.contains(&"f000") && !ids.contains(&"f009"));
    assert!(ids.contains(&"f010") && ids.contains(&"f059"));
    assert!(ids.contains(&"r000") && ids.contains(&"r039"));
    // New job is appended last (dict insertion order).
    assert_eq!(ids.last().copied(), Some(new_id));
    // Kept finished jobs are still in creation order.
    let first_kept = ids.iter().position(|id| *id == "f010").unwrap();
    assert_eq!(ids[first_kept], "f010");
}

#[tokio::test]
async fn search_album_requires_admin_token() {
    let app = test_app().await;

    let (status, _) = get(app.router(), "/api/admin/search-album?q=love").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // With a token it would hit the network — covered by the ignored test
    // below instead.
}

/// Network-dependent: run with `cargo test -- --ignored search_album`.
#[tokio::test]
#[ignore = "requires network + yt-dlp"]
async fn search_album_returns_results() {
    let app = test_app().await;
    let token = setup_admin(app.router()).await;

    let (status, json) = get_auth(
        app.router(),
        "/api/admin/search-album?q=never+gonna+give+you+up",
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let results = json.as_array().expect("array of results");
    assert!(!results.is_empty(), "expected at least one hit");
    let first = &results[0];
    for field in [
        "url",
        "title",
        "duration",
        "thumbnail",
        "uploader",
        "view_count",
    ] {
        assert!(first.get(field).is_some(), "missing {field}: {first}");
    }
}
