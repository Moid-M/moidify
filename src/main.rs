use moidify::auth::load_or_create_fernet;
use moidify::config::Config;
use moidify::{build_router, db, state};
use std::sync::Arc;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "moidify=info,tower_http=info".into()),
        )
        .init();

    // Subcommands share the binary so the shell wrappers don't need Python
    // (see src/cli.rs). No argument means "serve", as before.
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        None | Some("serve") => serve().await,
        Some("reset-password") => {
            let username = moidify::cli::run_reset_password_from_stdin().await?;
            println!("Updated password for admin user \"{username}\".");
            Ok(())
        }
        Some("help") | Some("--help") | Some("-h") => {
            println!(
                "moidify-server [serve]                 start the HTTP server (default)\n\
                 moidify-server reset-password          read a new admin password from stdin\n\
                 moidify-server help                    show this help"
            );
            Ok(())
        }
        Some(other) => {
            anyhow::bail!("unknown command `{other}` - run `moidify-server help` for the list")
        }
    }
}

async fn serve() -> anyhow::Result<()> {
    let config = Arc::new(Config::load());
    config.ensure_dirs()?;

    tracing::info!(
        port = config.port,
        music = %config.music_dir.display(),
        covers = %config.covers_dir.display(),
        db = %config.db_path.display(),
        "starting moidify"
    );

    let pool = db::connect(&config.db_path).await?;
    db::init(&pool).await?;
    tracing::info!("database ready");

    let fernet = Arc::new(load_or_create_fernet(&config.db_path)?);
    tracing::info!("fernet key ready");

    // Phase 4: expired-session cleanup runs periodically, not on every
    // authenticated request (Python pruned inline in get_user_from_token).
    moidify::auth::session::spawn_session_prune(pool.clone());
    let state = state::AppState::new(pool, config.clone(), fernet);
    // Python lifespan: background scan + file watcher + rescan scheduler.
    moidify::scanner::spawn_startup(state.clone());
    let app = build_router(state);

    // Phase 5: graceful shutdown — Ctrl-C / SIGTERM stop accepting new
    // connections and let in-flight requests finish instead of killing the
    // process mid-response.
    let bind = format!("{}:{}", config.bind, config.port);
    let listener = tokio::net::TcpListener::bind(&bind).await?;
    tracing::info!("listening on {bind}");
    // connect_info: the login/register rate limiter needs the peer IP
    // (`ClientIp` extension), which only exists with this make service.
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await?;
    tracing::info!("shutdown complete");
    Ok(())
}

/// Wait for Ctrl-C (all platforms) or SIGTERM (unix).
async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(e) = tokio::signal::ctrl_c().await {
            tracing::warn!(error = %e, "failed to install Ctrl-C handler");
            std::future::pending::<()>().await;
        }
    };

    #[cfg(unix)]
    let terminate = async {
        use tokio::signal::unix::{signal, SignalKind};
        match signal(SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(e) => {
                tracing::warn!(error = %e, "failed to install SIGTERM handler");
                std::future::pending::<()>().await;
            }
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    tracing::info!("shutdown signal received — draining connections");
}
