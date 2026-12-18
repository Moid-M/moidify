//! Security headers layer — exact values from Python `server.py`.
//!
//! Also hosts the client-IP capture used by the Phase 3 login/register rate
//! limits (Python read `request.client.host` directly; in axum the peer
//! address only exists when the server is built with
//! `into_make_service_with_connect_info`, so a middleware resolves it once
//! and hands it to handlers as an extension).

use axum::extract::{ConnectInfo, Request};
use axum::middleware::Next;
use axum::response::Response;
use std::net::SocketAddr;

/// Peer IP for rate limiting. `"unknown"` when connection info is absent
/// (integration tests drive the router via `oneshot`, which has no socket).
#[derive(Clone, Debug)]
pub struct ClientIp(pub String);

/// Insert [`ClientIp`] into the request extensions before routing to the
/// handler. The value is the real peer address — never a client-supplied
/// header, so it cannot be spoofed to dodge the IP rate limit.
pub async fn client_ip(mut request: Request, next: Next) -> Response {
    let ip = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|c| c.0.ip().to_string())
        .unwrap_or_else(|| "unknown".to_string());
    request.extensions_mut().insert(ClientIp(ip));
    next.run(request).await
}

pub async fn security_headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert("x-content-type-options", "nosniff".parse().unwrap());
    headers.insert("x-frame-options", "DENY".parse().unwrap());
    headers.insert("x-xss-protection", "1; mode=block".parse().unwrap());
    headers.insert(
        "referrer-policy",
        "strict-origin-when-cross-origin".parse().unwrap(),
    );
    headers.insert(
        "permissions-policy",
        "camera=(), microphone=(), geolocation=()".parse().unwrap(),
    );
    headers.insert(
        "content-security-policy",
        "default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; media-src 'self' blob:; connect-src 'self' ws: wss:; script-src 'self' 'unsafe-inline';"
            .parse()
            .unwrap(),
    );
    response
}
