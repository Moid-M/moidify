//! Last.fm endpoints — contracts from `routes/lastfm.py` as used by
//! `settings.js` (connect tab) and `player.js` (now-playing/scrobble).

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{setup_admin, test_app};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

/// POST JSON with the token header.
async fn post_auth(app: &axum::Router, uri: &str, token: &str, body: &str) -> (StatusCode, Value) {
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
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, json)
}

/// GET with the token header.
async fn get_auth(app: &axum::Router, uri: &str, token: &str) -> (StatusCode, Value) {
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
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, json)
}

/// GET without a token.
async fn get_anon(app: &axum::Router, uri: &str) -> (StatusCode, Value) {
    let response = app
        .clone()
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, json)
}

#[tokio::test]
async fn lastfm_status_anonymous_is_connected_false() {
    let t = test_app().await;
    let (status, json) = get_anon(t.router(), "/api/lastfm/status").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["connected"], json!(false));
}

#[tokio::test]
async fn lastfm_connect_requires_auth() {
    let t = test_app().await;
    let response = t
        .router()
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/lastfm/connect")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"username":"u","password":"p"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn lastfm_connect_without_keys_is_400() {
    let t = test_app().await;
    let token = setup_admin(t.router()).await;
    // Test config has no Last.fm keys → same 400 Python raises.
    let (status, json) = post_auth(
        t.router(),
        "/api/lastfm/connect",
        &token,
        r#"{"username":"scrobbler","password":"secret"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["detail"], "Last.fm API not configured on server");
}

#[tokio::test]
async fn lastfm_status_roundtrip_and_disconnect() {
    let t = test_app().await;
    let token = setup_admin(t.router()).await;
    let (uid,): (i64,) = sqlx::query_as("SELECT id FROM users LIMIT 1")
        .fetch_one(&t.pool)
        .await
        .unwrap();

    // Not connected yet.
    let (status, json) = get_auth(t.router(), "/api/lastfm/status", &token).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["connected"], json!(false));

    // Simulate a successful connect (the outbound call needs real API keys).
    sqlx::query(
        "INSERT INTO lastfm_settings (user_id, lastfm_username, session_key) VALUES (?, ?, ?)",
    )
    .bind(uid)
    .bind("scrobbler")
    .bind("session-key-123")
    .execute(&t.pool)
    .await
    .unwrap();

    let (status, json) = get_auth(t.router(), "/api/lastfm/status", &token).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["connected"], json!(true));
    assert_eq!(json["username"], "scrobbler");

    // Disconnect clears it.
    let (status, json) = post_auth(t.router(), "/api/lastfm/disconnect", &token, "").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["ok"], json!(true));
    let (status, json) = get_auth(t.router(), "/api/lastfm/status", &token).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["connected"], json!(false));
}

#[tokio::test]
async fn lastfm_now_playing_and_scrobble_need_connection() {
    let t = test_app().await;
    let token = setup_admin(t.router()).await;

    let (status, json) = post_auth(
        t.router(),
        "/api/lastfm/now-playing",
        &token,
        r#"{"artist":"A","track":"T"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["detail"], "Last.fm not connected");

    let (status, json) = post_auth(
        t.router(),
        "/api/lastfm/scrobble",
        &token,
        r#"{"artist":"A","track":"T"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["detail"], "Last.fm not connected");
}
