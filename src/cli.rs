//! Operational subcommands for the `moidify-server` binary.
//!
//! The Python install shipped a `moidify reset-password` shell command that
//! shelled out to `python3` for PBKDF2, Fernet and SQLite. The Rust port has
//! all three natively, so the command is a subcommand of the server binary
//! instead — the shell wrapper just feeds it the password on stdin.

use crate::auth::fernet::Fernet;
use crate::auth::{load_or_create_fernet, password};
use crate::db;
use crate::error::AppError;
use sqlx::SqlitePool;

/// Minimum length enforced here as a backstop; the interactive wrapper
/// applies the full policy (lowercase + uppercase + digit) before calling in.
pub const MIN_PASSWORD_LEN: usize = 8;

/// Reset the password of the first admin user (`is_admin = 1`, lowest id —
/// the same row `setup_init` creates) and refresh the Fernet-encrypted copy
/// that Subsonic token auth compares against.
///
/// Returns the username that was updated.
pub async fn reset_admin_password(
    pool: &SqlitePool,
    fernet: &Fernet,
    new_password: &str,
) -> Result<String, AppError> {
    if new_password.chars().count() < MIN_PASSWORD_LEN {
        return Err(AppError::BadRequest(format!(
            "password must be at least {MIN_PASSWORD_LEN} characters"
        )));
    }

    let row: Option<(i64, String)> =
        sqlx::query_as("SELECT id, username FROM users WHERE is_admin = 1 ORDER BY id LIMIT 1")
            .fetch_optional(pool)
            .await
            .map_err(|e| AppError::Internal(e.into()))?;
    let Some((id, username)) = row else {
        return Err(AppError::NotFound(
            "no admin user found in the database".into(),
        ));
    };

    let salt = password::generate_salt();
    let hash = password::hash_password(new_password, &salt);

    // failed_attempts/locked_until are cleared too: a lockout should not
    // survive an operator physically resetting the password.
    sqlx::query(
        "UPDATE users SET password_hash = ?, salt = ?, failed_attempts = 0, \
         locked_until = NULL WHERE id = ?",
    )
    .bind(&hash)
    .bind(&salt)
    .bind(id)
    .execute(pool)
    .await
    .map_err(|e| AppError::Internal(e.into()))?;

    crate::auth::store_subsonic_password(pool, fernet, id, new_password).await?;
    Ok(username)
}

/// Read the password for `reset-password` from stdin (keeps it out of `argv`,
/// where `ps` would show it) and run the reset against the configured DB.
///
/// Returns a human-readable summary line for the shell wrapper to print.
pub async fn run_reset_password_from_stdin() -> anyhow::Result<String> {
    use std::io::Read;

    let mut buf = String::new();
    std::io::stdin().read_to_string(&mut buf)?;
    let password = buf.trim_end_matches(['\r', '\n']);
    if password.is_empty() {
        anyhow::bail!("no password received on stdin");
    }

    let config = crate::config::Config::load();
    let pool = db::connect(&config.db_path).await?;
    db::init(&pool).await?;
    let fernet = load_or_create_fernet(&config.db_path)?;

    let username = reset_admin_password(&pool, &fernet, password).await?;
    Ok(username)
}
