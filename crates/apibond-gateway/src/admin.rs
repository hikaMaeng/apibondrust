use crate::Gateway;
use crate::answer::{self, CancelGuard};
use apibond_config::AdminConfig;
use apibond_wire::names::RELOAD;
use apibond_wire::reload::{self, ReloadReply};
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router, routing::post};
use ruvent::Envelope;
use serde_json::json;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::sync::Mutex;

struct Admin {
    config: AdminConfig,
    gateway: Arc<Gateway>,
    pending: Mutex<()>,
}

pub(crate) fn router(gateway: Arc<Gateway>, config: AdminConfig) -> Router {
    let admin = Arc::new(Admin { config, gateway, pending: Mutex::new(()) });
    Router::new().route("/admin/reload", post(reload)).with_state(admin)
}

async fn reload(State(admin): State<Arc<Admin>>, peer: Option<axum::Extension<ConnectInfo<SocketAddr>>>, headers: HeaderMap) -> Response {
    if !peer.is_some_and(|peer| peer.0.0.ip().is_loopback()) {
        return (StatusCode::FORBIDDEN, Json(json!({"error":"loopback_required"}))).into_response();
    }
    let mut authorization = headers.get_all(header::AUTHORIZATION).iter();
    let token = authorization.next().and_then(|value| value.to_str().ok()).and_then(|value| value.split_once(' '));
    if authorization.next().is_some() || !token.is_some_and(|(scheme, token)| scheme.eq_ignore_ascii_case("Bearer") && admin.config.key.authenticates(token)) {
        return (StatusCode::UNAUTHORIZED, [(header::WWW_AUTHENTICATE, "Bearer")], Json(json!({"error":"unauthorized"}))).into_response();
    }
    let Ok(_guard) = admin.pending.try_lock() else {
        return (StatusCode::CONFLICT, Json(json!({"error":"reload_in_progress"}))).into_response();
    };
    match tokio::time::timeout(reload::TIMEOUT, submit(&admin)).await {
        Ok(reply) => (StatusCode::from_u16(reply.status).unwrap_or(StatusCode::BAD_GATEWAY), Json(reply.body)).into_response(),
        Err(_) => (StatusCode::GATEWAY_TIMEOUT, Json(json!({"error":"reload_timeout"}))).into_response(),
    }
}

async fn submit(admin: &Admin) -> ReloadReply {
    let bytes = match tokio::fs::read(&admin.config.path).await {
        Ok(bytes) => bytes,
        Err(_) => return ReloadReply { status: 422, body: json!({"error":"config_unreadable"}) },
    };
    let mut answer = match answer::open(&admin.gateway.fanout).await {
        Ok(answer) => answer,
        Err(_) => return ReloadReply { status: 503, body: json!({"error":"event_server_unavailable"}) },
    };
    let payload = admin.config.key.issue(answer.channel.0, reload::fingerprint(&bytes), reload::now_ms());
    let event = Envelope::claimable(answer.channel, RELOAD, payload);
    let sent = match admin.gateway.producer.send(event).await {
        Ok(sent) => sent,
        Err(_) => return ReloadReply { status: 503, body: json!({"error":"event_server_unavailable"}) },
    };
    let mut guard = CancelGuard::new(admin.gateway.producer.clone(), answer.channel, Some(sent));
    let Some(reply) = answer.control_reply().await.and_then(|body| serde_json::from_slice(&body).ok()) else {
        return ReloadReply { status: 502, body: json!({"error":"invalid_reload_reply"}) };
    };
    guard.finish();
    reply
}
