use crate::Gateway;
use crate::answer::{self, CancelGuard};
use apibond_config::AdminConfig;
use apibond_wire::names::RELOAD;
use apibond_wire::reload::{self, ReloadReply};
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::{
    Json, Router,
    routing::{get, post},
};
use ruvent_contract::Envelope;
use serde_json::json;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::sync::Mutex;

struct Admin {
    config: AdminConfig,
    gateway: Arc<Gateway>,
    pending: Mutex<()>,
    telemetry_drain: Arc<Mutex<()>>,
}

#[derive(serde::Serialize)]
struct TelemetryDrain {
    records: Vec<crate::telemetry::Record>,
}

pub(crate) fn router(gateway: Arc<Gateway>, config: AdminConfig) -> Router {
    gateway.telemetry.enable();
    let admin = Arc::new(Admin { config, gateway, pending: Mutex::new(()), telemetry_drain: Arc::default() });
    Router::new()
        .route("/admin/reload", post(reload))
        .route("/admin/healthz", get(health))
        .route("/admin/status", get(status))
        .route("/admin/models", get(models))
        .route("/admin/tokens", get(tokens).post(change_tokens))
        .route("/admin/telemetry/drain", post(drain_telemetry))
        .route_layer(middleware::from_fn_with_state(admin.clone(), authenticate))
        .with_state(admin)
}

async fn authenticate(State(admin): State<Arc<Admin>>, request: Request, next: Next) -> Response {
    if !request.extensions().get::<ConnectInfo<SocketAddr>>().is_some_and(|peer| peer.0.ip().is_loopback()) {
        return (StatusCode::FORBIDDEN, Json(json!({"error":"loopback_required"}))).into_response();
    }
    let mut authorization = request.headers().get_all(header::AUTHORIZATION).iter();
    let token = authorization.next().and_then(|value| value.to_str().ok()).and_then(|value| value.split_once(' '));
    if authorization.next().is_some() || !token.is_some_and(|(scheme, token)| scheme.eq_ignore_ascii_case("Bearer") && admin.config.key.authenticates(token)) {
        return (StatusCode::UNAUTHORIZED, [(header::WWW_AUTHENTICATE, "Bearer")], Json(json!({"error":"unauthorized"}))).into_response();
    }
    let mut response = next.run(request).await;
    response.headers_mut().insert(header::CACHE_CONTROL, axum::http::HeaderValue::from_static("no-store"));
    response
}

fn management_error(error: crate::errors::ApiError) -> Response {
    let status = StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (status, Json(json!({"error":error.message}))).into_response()
}

async fn tokens(State(admin): State<Arc<Admin>>) -> Json<serde_json::Value> {
    Json(admin.gateway.tokens.view(&admin.gateway.config))
}

async fn drain_telemetry(State(admin): State<Arc<Admin>>) -> Response {
    let Ok(guard) = admin.telemetry_drain.clone().try_lock_owned() else {
        return StatusCode::CONFLICT.into_response();
    };
    match tokio::task::spawn_blocking(move || {
        let _guard = guard;
        Json(TelemetryDrain { records: admin.gateway.telemetry.drain() }).into_response()
    }).await {
        Ok(response) => response,
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn change_tokens(State(admin): State<Arc<Admin>>, Json(change): Json<crate::tokens::Change>) -> Response {
    match tokio::task::spawn_blocking(move || admin.gateway.tokens.change(change, &admin.gateway.config)).await {
        Ok(Ok(value)) => Json(value).into_response(),
        Ok(Err(error)) => management_error(error),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error":"token_update_failed"}))).into_response(),
    }
}

async fn status(State(admin): State<Arc<Admin>>) -> Response {
    crate::dispatch::status(&admin.gateway).await.unwrap_or_else(management_error)
}

async fn health(State(admin): State<Arc<Admin>>) -> Json<serde_json::Value> {
    admin.gateway.health()
}

async fn models(State(admin): State<Arc<Admin>>, uri: axum::http::Uri, headers: HeaderMap) -> Response {
    crate::models::response(&admin.gateway.config, &uri, &headers).unwrap_or_else(management_error)
}

async fn reload(State(admin): State<Arc<Admin>>) -> Response {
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
