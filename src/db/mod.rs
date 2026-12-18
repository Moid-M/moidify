use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::SqlitePool;
use std::str::FromStr;

pub mod models;
pub mod schema;

/// Open a SQLite pool with the same PRAGMAs the Python server used:
/// WAL, NORMAL synchronous, foreign keys ON.
pub async fn connect(db_path: &std::path::Path) -> anyhow::Result<SqlitePool> {
    if let Some(parent) = db_path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }

    let url = format!("sqlite:{}?mode=rwc", db_path.display());
    let options = SqliteConnectOptions::from_str(&url)?
        .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
        .synchronous(sqlx::sqlite::SqliteSynchronous::Normal)
        .foreign_keys(true)
        .busy_timeout(std::time::Duration::from_secs(5));

    let pool = SqlitePoolOptions::new()
        // Small default pool: SQLite serializes writes anyway, and large
        // pools exhaust file descriptors when many tests run in parallel.
        .max_connections(4)
        .connect_with(options)
        .await?;

    Ok(pool)
}

/// Run schema creation + column-add migrations (idempotent).
pub async fn init(pool: &SqlitePool) -> anyhow::Result<()> {
    schema::migrate(pool).await
}

/// Phase 3: detect a SQLite UNIQUE constraint failure so callers can answer
/// 400 instead of 500 when the pre-INSERT existence check loses a race
/// (code 2067 = `SQLITE_CONSTRAINT_UNIQUE`).
pub fn is_unique_violation(err: &sqlx::Error) -> bool {
    match err {
        sqlx::Error::Database(db) => {
            db.code().as_deref() == Some("2067")
                || db.message().contains("UNIQUE constraint failed")
        }
        _ => false,
    }
}
