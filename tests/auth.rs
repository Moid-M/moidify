mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{get, get_auth, post_json, setup_admin, test_app};
use tower::ServiceExt;

// ── Health / version ────────────────────────────────────────────────────────

#[tokio::test]
async fn health_returns_ok() {
    let t = test_app().await;
    let app = t.router();
    let (status, json) = get(app, "/health").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json, serde_json::json!({ "status": "ok" }));
}

#[tokio::test]
async fn version_returns_string() {
    let t = test_app().await;
    let app = t.router();
    let (status, json) = get(app, "/api/version").await;
    assert_eq!(status, StatusCode::OK);
    assert!(json["version"].is_string());
}

// ── Schema ──────────────────────────────────────────────────────────────────

#[tokio::test]
async fn schema_is_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("idem.db");
    let pool = db::connect(&db_path).await.unwrap();
    db::init(&pool).await.unwrap();
    db::init(&pool).await.unwrap();

    let (count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM sqlite_master WHERE type='table'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(count >= 13, "expected >=13 tables, got {count}");
}

// ── Session expiry (Phase 4) ─────────────────────────────────────────────────

#[tokio::test]
async fn expired_sessions_pruned_off_the_request_path() {
    let t = test_app().await;
    let token = setup_admin(t.router()).await;
    let hash = moidify::auth::session::token_hash(&token);

    // Expire the session behind the API's back.
    sqlx::query("UPDATE sessions SET expires_at = 1 WHERE token = ?")
        .bind(&hash)
        .execute(&t.pool)
        .await
        .unwrap();

    // Expired → no longer authenticates …
    let user = moidify::auth::session::get_user_from_token(&t.pool, &token)
        .await
        .unwrap();
    assert!(user.is_none(), "expired session must not authenticate");

    // … but the lookup no longer DELETEs rows (Phase 4 moved that write to
    // a periodic prune task; it used to run on every authenticated request).
    let (n,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM sessions WHERE token = ?")
        .bind(&hash)
        .fetch_one(&t.pool)
        .await
        .unwrap();
    assert_eq!(n, 1, "get_user_from_token must not delete expired rows");

    // The periodic pass clears it.
    let affected = moidify::auth::session::prune_expired_sessions(&t.pool)
        .await
        .unwrap();
    assert_eq!(affected, 1);
    let (n,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM sessions WHERE token = ?")
        .bind(&hash)
        .fetch_one(&t.pool)
        .await
        .unwrap();
    assert_eq!(n, 0, "prune must remove the expired row");
}

#[tokio::test]
async fn column_migration_adds_password_encrypted() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("mig.db");
    let pool = db::connect(&db_path).await.unwrap();

    sqlx::query(
        "CREATE TABLE users (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            username TEXT UNIQUE NOT NULL,
            password_hash TEXT NOT NULL,
            salt TEXT NOT NULL
        )",
    )
    .execute(&pool)
    .await
    .unwrap();

    db::init(&pool).await.unwrap();

    let cols: Vec<(i64, String)> = sqlx::query_as("PRAGMA table_info(users)")
        .fetch_all(&pool)
        .await
        .unwrap();
    let names: Vec<String> = cols.into_iter().map(|(_, n)| n).collect();
    assert!(names.contains(&"password_encrypted".to_string()));
    assert!(names.contains(&"is_admin".to_string()));
}

/// Phase 5: `play_history.user_id` is added to pre-existing databases, and
/// rows written before the migration keep NULL (unattributable, shown to
/// nobody) instead of being reassigned to some user.
#[tokio::test]
async fn column_migration_adds_play_history_user_id() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("mig-play.db");
    let pool = db::connect(&db_path).await.unwrap();

    // Old-shape table: no user_id column, one legacy row.
    sqlx::query(
        "CREATE TABLE play_history (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            track_id INTEGER NOT NULL,
            played_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP
        )",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO play_history (track_id) VALUES (1)")
        .execute(&pool)
        .await
        .unwrap();

    db::init(&pool).await.unwrap();
    db::init(&pool).await.unwrap(); // idempotent

    let cols: Vec<(i64, String)> = sqlx::query_as("PRAGMA table_info(play_history)")
        .fetch_all(&pool)
        .await
        .unwrap();
    let names: Vec<String> = cols.into_iter().map(|(_, n)| n).collect();
    assert!(names.contains(&"user_id".to_string()), "{names:?}");

    let (uid,): (Option<i64>,) = sqlx::query_as("SELECT user_id FROM play_history WHERE id = 1")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(uid, None, "legacy row must stay unattributed");

    // The composite index the feed query relies on exists.
    let idx: Vec<(String,)> = sqlx::query_as(
        "SELECT name FROM sqlite_master WHERE type = 'index' AND name = 'idx_play_history_user_played'",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(idx.len(), 1);
}

// Need `db` in scope for schema tests.
use moidify::db;

// ── Setup flow ──────────────────────────────────────────────────────────────

#[tokio::test]
async fn setup_status_needs_setup_initially() {
    let t = test_app().await;
    let app = t.router();
    let (status, json) = get(app, "/api/setup/status").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["setup_needed"], true);
    assert_eq!(json["has_admin"], false);
}

#[tokio::test]
async fn setup_init_creates_admin_and_token() {
    let t = test_app().await;
    let app = t.router();
    let (status, json) = post_json(
        app,
        "/api/setup/init",
        r#"{"username":"admin","password":"TestPass123!"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert!(json["token"].is_string());
    assert_eq!(json["user"]["username"], "admin");

    let (status, json) = get(app, "/api/setup/status").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["setup_needed"], false);
    assert_eq!(json["has_admin"], true);
}

#[tokio::test]
async fn setup_init_twice_fails() {
    let t = test_app().await;
    let app = t.router();
    setup_admin(app).await;
    let (status, json) = post_json(
        app,
        "/api/setup/init",
        r#"{"username":"other","password":"TestPass123!"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json["detail"], "Setup already completed");
}

#[tokio::test]
async fn setup_init_rejects_weak_password() {
    let t = test_app().await;
    let app = t.router();
    let (status, json) = post_json(
        app,
        "/api/setup/init",
        r#"{"username":"admin","password":"weak"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(json["detail"]
        .as_str()
        .unwrap()
        .contains("at least 8 characters"));
}

// ── Login ───────────────────────────────────────────────────────────────────

#[tokio::test]
async fn login_success_returns_token() {
    let t = test_app().await;
    let app = t.router();
    setup_admin(app).await;
    let (status, json) = post_json(
        app,
        "/api/auth/login",
        r#"{"username":"admin","password":"TestPass123!"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert!(json["token"].is_string());
    assert_eq!(json["user"]["username"], "admin");
}

#[tokio::test]
async fn login_wrong_password_401() {
    let t = test_app().await;
    let app = t.router();
    setup_admin(app).await;
    let (status, _) = post_json(
        app,
        "/api/auth/login",
        r#"{"username":"admin","password":"wrong"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn login_unknown_user_401() {
    let t = test_app().await;
    let app = t.router();
    let (status, _) = post_json(
        app,
        "/api/auth/login",
        r#"{"username":"ghost","password":"TestPass123!"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

// ── Phase 3: rate limiting (failure-only + per-IP keys) ─────────────────────

#[tokio::test]
async fn successful_logins_do_not_consume_rate_limit() {
    let t = test_app().await;
    let app = t.router();
    setup_admin(app).await;
    // Python's limiter recorded every attempt, so 10 logins in 15 minutes
    // locked out the legitimate user. Successes must not consume budget.
    for i in 0..15 {
        let (status, json) = post_json(
            app,
            "/api/auth/login",
            r#"{"username":"admin","password":"TestPass123!"}"#,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "login {i}: {json}");
    }
}

#[tokio::test]
async fn failed_logins_limited_by_ip_across_usernames() {
    let t = test_app().await;
    let app = t.router();
    // 30 failures with *distinct* usernames: the per-user key never trips,
    // so only the per-IP key can stop a credential spray.
    for i in 0..30 {
        let body = format!(r#"{{"username":"ghost{i}","password":"nope"}}"#);
        let (status, _) = post_json(app, "/api/auth/login", &body).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "attempt {i}");
    }
    let (status, json) = post_json(
        app,
        "/api/auth/login",
        r#"{"username":"ghostx","password":"nope"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{json}");
    assert_eq!(json["detail"], "Too many login attempts. Try again later.");
}

#[tokio::test]
async fn registration_limited_per_ip() {
    let t = test_app().await;
    let app = t.router();
    setup_admin(app).await;
    // Weak passwords → 400 after the limiter already recorded the attempt;
    // distinct usernames so only the per-IP key fills up.
    for i in 0..20 {
        let body = format!(r#"{{"username":"u{i}","password":"x"}}"#);
        let (status, _) = post_json(app, "/api/auth/register", &body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "attempt {i}");
    }
    let (status, json) = post_json(
        app,
        "/api/auth/register",
        r#"{"username":"u99","password":"x"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{json}");
    assert_eq!(
        json["detail"],
        "Too many registration attempts. Try again later."
    );
}

// ── Phase 3: CORS is same-origin only by default ────────────────────────────

#[tokio::test]
async fn cors_is_not_permissive() {
    let t = test_app().await;
    let app = t.router();

    // A cross-origin request must not come back with an allow-origin header
    // (`CorsLayer::permissive()` used to grant every website access).
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/version")
                .header("origin", "https://evil.example")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(response
        .headers()
        .get("access-control-allow-origin")
        .is_none());

    // A cross-origin preflight must not be granted either.
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("OPTIONS")
                .uri("/api/auth/login")
                .header("origin", "https://evil.example")
                .header("access-control-request-method", "POST")
                .header("access-control-request-headers", "content-type, token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(response
        .headers()
        .get("access-control-allow-origin")
        .is_none());
}

// ── Phase 3: registration UNIQUE race → 400, not 500 ────────────────────────

#[tokio::test]
async fn unique_constraint_failure_is_detected() {
    let t = test_app().await;
    let insert = "INSERT INTO users (username, password_hash, salt) VALUES ('dup','h','s')";
    sqlx::query(insert).execute(&t.pool).await.unwrap();
    // Second insert violates `username UNIQUE` — the exact error the
    // register/create handlers map to 400 "Username already taken".
    let err = sqlx::query(insert).execute(&t.pool).await.unwrap_err();
    assert!(db::is_unique_violation(&err), "{err:?}");
}

// ── /api/auth/me ────────────────────────────────────────────────────────────

#[tokio::test]
async fn me_with_valid_token() {
    let t = test_app().await;
    let app = t.router();
    let token = setup_admin(app).await;
    let (status, json) = get_auth(app, "/api/auth/me", &token).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["username"], "admin");
    assert_eq!(json["is_admin"], 1);
}

#[tokio::test]
async fn me_without_token_401() {
    let t = test_app().await;
    let app = t.router();
    let (status, _) = get(app, "/api/auth/me").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn me_with_bogus_token_401() {
    let t = test_app().await;
    let app = t.router();
    let (status, _) = get_auth(app, "/api/auth/me", "not-a-real-token").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

// ── Logout ──────────────────────────────────────────────────────────────────

#[tokio::test]
async fn logout_revokes_token() {
    let t = test_app().await;
    let app = t.router();
    let token = setup_admin(app).await;

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/logout")
                .header("token", &token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let (status, body) = get_auth(app, "/api/auth/me", &token).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "body={body}");
}

// ── Registration gating (security regressions) ──────────────────────────────

#[tokio::test]
async fn registration_blocked_before_setup() {
    let t = test_app().await;
    let app = t.router();
    let (status, json) = post_json(
        app,
        "/api/auth/register",
        r#"{"username":"sneaky","password":"TestPass123!"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(json["detail"], "Registration is disabled");
}

#[tokio::test]
async fn registration_open_after_setup() {
    let t = test_app().await;
    let app = t.router();
    setup_admin(app).await;
    let (status, json) = post_json(
        app,
        "/api/auth/register",
        r#"{"username":"alice","password":"TestPass123!"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["ok"], true);
}

// ── Password storage (security regression) ──────────────────────────────────

#[tokio::test]
async fn password_hash_not_plaintext_in_db() {
    let t = test_app().await;
    let app = t.router();
    setup_admin(app).await;

    // Reach into AppState via a second setup path — query DB directly.
    // We rebuild a connection from the same temp path by re-reading via login
    // side effects is hard here; instead assert through a fresh app is not
    // possible. Use SQLx on the same DB the app uses: re-open via env is
    // messy, so verify the hash shape through the users table by making the
    // app do a login and then checking via a raw query on a new connection
    // to the SAME file — which we can't easily get from the Router.
    //
    // Simpler: use the known DB path from the fixture by constructing the
    // app ourselves here.
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("pwtest.db");
    let config = moidify::config::Config {
        db_path: db_path.clone(),
        ..Default::default()
    };
    config.ensure_dirs().unwrap();
    let pool = db::connect(&db_path).await.unwrap();
    db::init(&pool).await.unwrap();
    let fernet = std::sync::Arc::new(moidify::auth::load_or_create_fernet(&db_path).unwrap());
    let state = moidify::state::AppState::new(pool.clone(), std::sync::Arc::new(config), fernet);
    let app = moidify::build_router(state);

    setup_admin(&app).await;

    let row: (String, String, Option<String>) = sqlx::query_as(
        "SELECT password_hash, salt, password_encrypted FROM users WHERE username = 'admin'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let (hash, salt, enc) = row;
    assert!(
        !hash.contains("TestPass123!"),
        "hash must not contain plaintext"
    );
    assert!(!salt.contains("TestPass123!"));
    assert!(enc.is_some(), "password_encrypted must be set");
    assert!(
        !enc.as_ref().unwrap().contains("TestPass123!"),
        "encrypted copy must not be plaintext"
    );
}

// ── No admin auto-promote (security regression) ─────────────────────────────

#[tokio::test]
async fn no_admin_autopromote_on_init() {
    use moidify::auth::password::new_password;
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("auto.db");
    let pool = db::connect(&db_path).await.unwrap();
    db::init(&pool).await.unwrap();

    // Insert a NON-admin user literally named "admin".
    let (hash, salt) = new_password("TestPass123!");
    sqlx::query(
        "INSERT INTO users (username, password_hash, salt, is_admin) VALUES ('admin', ?, ?, 0)",
    )
    .bind(&hash)
    .bind(&salt)
    .execute(&pool)
    .await
    .unwrap();

    // Re-run migrate — must NOT flip is_admin.
    db::init(&pool).await.unwrap();

    let (is_admin,): (i64,) = sqlx::query_as("SELECT is_admin FROM users WHERE username = 'admin'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(is_admin, 0, "init must not auto-promote user 'admin'");
}

// ─── reset-password subcommand (Phase 7) ─────────────────────────────────────

#[tokio::test]
async fn reset_admin_password_updates_hash_and_subsonic_copy() {
    let t = test_app().await;
    let app = t.router();
    setup_admin(app).await;

    // Lock the account first: the reset must clear the lockout too.
    sqlx::query(
        "UPDATE users SET failed_attempts = 5, locked_until = 9999999999 \
         WHERE username = 'admin'",
    )
    .execute(&t.pool)
    .await
    .unwrap();

    let username = moidify::cli::reset_admin_password(&t.pool, &t.state.fernet, "FreshPass42")
        .await
        .expect("reset");
    assert_eq!(username, "admin");

    let (hash, salt, enc, attempts, locked): (String, String, Option<String>, i64, Option<i64>) =
        sqlx::query_as(
            "SELECT password_hash, salt, password_encrypted, failed_attempts, locked_until \
             FROM users WHERE username = 'admin'",
        )
        .fetch_one(&t.pool)
        .await
        .unwrap();
    assert_eq!(attempts, 0, "lockout counter must be cleared");
    assert!(locked.is_none(), "lockout expiry must be cleared");
    assert_eq!(
        hash,
        moidify::auth::password::hash_password("FreshPass42", &salt)
    );

    // Subsonic token auth compares against this Fernet copy.
    let enc = enc.expect("password_encrypted must be written");
    let plain = t.state.fernet.decrypt(enc.as_bytes()).expect("decrypt");
    assert_eq!(plain, b"FreshPass42");

    // Old password stops working, new one works.
    let (status, _) = post_json(
        app,
        "/api/auth/login",
        r#"{"username":"admin","password":"TestPass123!"}"#,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "old password must be dead"
    );
    let (status, json) = post_json(
        app,
        "/api/auth/login",
        r#"{"username":"admin","password":"FreshPass42"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "new password must work: {json}");
}

#[tokio::test]
async fn reset_admin_password_rejects_short_password() {
    let t = test_app().await;
    let err = moidify::cli::reset_admin_password(&t.pool, &t.state.fernet, "short")
        .await
        .unwrap_err();
    assert!(matches!(err, moidify::error::AppError::BadRequest(_)));
}
