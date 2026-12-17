//! HTTPS server: phone page + WSS signaling, local network only.

use crate::{engine::Inner, lanfilter, session};
use axum::{
    body::Body,
    extract::{ws::WebSocketUpgrade, ConnectInfo, Request, State},
    http::{header, HeaderMap, StatusCode, Uri},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
use std::{net::SocketAddr, sync::Arc};

#[derive(rust_embed::RustEmbed)]
#[folder = "../../web/phone/"]
struct Assets;

pub(crate) fn router(inner: Arc<Inner>) -> Router {
    Router::new()
        .route("/ws", get(ws_handler))
        .route("/healthz", get(|| async { "ok" }))
        .route("/duosense-ca.crt", get(ca_cert))
        .route("/ca-info", get(|State(i): State<Arc<Inner>>| async move {
            axum::Json(serde_json::json!({ "name": i.ca_name, "fingerprint": i.ca_fingerprint }))
        }))
        .fallback(static_handler)
        .layer(middleware::from_fn(lan_only))
        .with_state(inner)
}

async fn lan_only(ConnectInfo(addr): ConnectInfo<SocketAddr>, req: Request, next: Next) -> Response {
    if !lanfilter::is_local(addr.ip()) {
        tracing::warn!("refused non-local connection from {}", addr.ip());
        return (StatusCode::FORBIDDEN, crate::ErrorCode::NotLocalNetwork.explain()).into_response();
    }
    next.run(req).await
}

async fn ws_handler(
    ws: WebSocketUpgrade,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(inner): State<Arc<Inner>>,
) -> Response {
    // Block cross-site WebSocket hijacking: Origin must be this server.
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("");
    let origin = headers.get(header::ORIGIN).and_then(|h| h.to_str().ok()).unwrap_or("");
    if !origin.is_empty() && origin != format!("https://{host}") {
        return (StatusCode::FORBIDDEN, "bad origin").into_response();
    }
    ws.max_message_size(256 * 1024)
        .on_upgrade(move |socket| session::run(socket, addr.ip(), inner))
}

/// The local CA certificate (public, no secrets). Installing it on the phone
/// removes the browser's certificate warning.
async fn ca_cert(State(inner): State<Arc<Inner>>) -> Response {
    Response::builder()
        .header(header::CONTENT_TYPE, "application/x-x509-ca-cert")
        .header(header::CONTENT_DISPOSITION, "attachment; filename=\"DuoSense-CA.crt\"")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(inner.ca_der.clone()))
        .unwrap()
}

async fn static_handler(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let path = if path.is_empty() { "index.html" } else { path };
    let Some(file) = Assets::get(path) else {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    };
    let mime = match path.rsplit('.').next().unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "json" | "webmanifest" => "application/manifest+json",
        "mp4" => "video/mp4",
        _ => "application/octet-stream",
    };
    Response::builder()
        .header(header::CONTENT_TYPE, mime)
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header("Referrer-Policy", "no-referrer")
        .header(
            header::CONTENT_SECURITY_POLICY,
            "default-src 'self'; connect-src 'self' wss:; img-src 'self' data:; media-src 'self' blob: data:; style-src 'self'; script-src 'self'; frame-ancestors 'none'",
        )
        .body(Body::from(file.data.into_owned()))
        .unwrap()
}
