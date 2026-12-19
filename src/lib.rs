//! Moidify library crate — shared by the `moidify-server` binary and tests.

pub mod auth;
pub mod cli;
pub mod config;
pub mod db;
pub mod error;
pub mod routes;
pub mod scanner;
pub mod services;
pub mod state;
pub mod util;

use axum::http::{HeaderName, HeaderValue, Method};
use axum::Router;
use tower_http::compression::CompressionLayer;
use tower_http::cors::CorsLayer;
use tower_http::set_header::SetResponseHeaderLayer;
use tower_http::trace::TraceLayer;

/// Phase 6: without `Cache-Control` the browser fell back to *heuristic*
/// caching (10% of the age since `Last-Modified`), so a changed `.js`/`.css`
/// could stay stale for hours — the smoke test hit exactly that. `no-cache`
/// still allows the response to be cached, but requires revalidation, and
/// `ServeDir` answers `If-Modified-Since` with a cheap 304.
///
/// Long-lived immutable caching needs fingerprinted URLs; tracked in TODO
/// Phase 7 rather than bolted on here.
fn revalidate_cache() -> SetResponseHeaderLayer<HeaderValue> {
    SetResponseHeaderLayer::overriding(
        axum::http::header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache"),
    )
}

/// Phase 3 CORS: the frontend is served from this same origin (same-origin
/// requests never need CORS headers), and `CorsLayer::permissive()` let
/// *any* website drive the API with the user's ambient auth. Default is now
/// "no cross-origin access"; split deployments can opt in with
/// `MOIDIFY_CORS_ORIGINS="https://a.example, https://b.example"`.
fn configured_cors() -> CorsLayer {
    let mut layer = CorsLayer::new();
    if let Ok(raw) = std::env::var("MOIDIFY_CORS_ORIGINS") {
        let origins: Vec<HeaderValue> = raw
            .split([',', ' '])
            .filter(|s| !s.is_empty())
            .filter_map(|s| HeaderValue::from_str(s).ok())
            .collect();
        if !origins.is_empty() {
            layer = layer
                .allow_origin(origins)
                .allow_methods([
                    Method::GET,
                    Method::POST,
                    Method::PUT,
                    Method::DELETE,
                    Method::OPTIONS,
                ])
                .allow_headers([
                    axum::http::header::CONTENT_TYPE,
                    axum::http::header::AUTHORIZATION,
                    HeaderName::from_static("token"),
                ]);
        }
    }
    layer
}

/// Build the full application router (same stack the binary serves).
pub fn build_router(state: state::AppState) -> Router {
    // Phase 5: runtime install root — `env!("CARGO_MANIFEST_DIR")` baked the
    // build directory into the binary, so a released build could not be moved.
    let static_dir = crate::config::base_dir().join("static");
    Router::new()
        .merge(routes::api_router())
        // Pages and static assets are revalidated on every load (see
        // `revalidate_cache`); the API keeps its own caching semantics.
        .merge(routes::pages::router().layer(revalidate_cache()))
        .nest_service(
            "/static",
            tower::ServiceBuilder::new()
                .layer(revalidate_cache())
                .service(tower_http::services::ServeDir::new(static_dir)),
        )
        .fallback(routes::not_found)
        .layer(axum::middleware::from_fn(
            crate::util::security::security_headers,
        ))
        .layer(axum::middleware::from_fn(crate::util::security::client_ip))
        .layer(CompressionLayer::new())
        .layer(configured_cors())
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}
