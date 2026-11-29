use crate::routing::{ReloadError, RoutingTable};
use apibond_config::{AdminConfig, ProcessEnv};
use apibond_wire::Outcome;
use apibond_wire::names::{OUTCOME, RELOAD};
use apibond_wire::reload::{self, ReloadReply};
use bytes::Bytes;
use ruvent_client::worker::{Context, Retry, Service};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

pub(crate) fn service(config: AdminConfig, routing: Arc<RoutingTable>) -> Service {
    let config = Arc::new(config);
    Service::typed().slots(1).lease(Duration::from_secs(30)).run_limit(reload::TIMEOUT).on(RELOAD, move |cx| handle(config.clone(), routing.clone(), cx))
}

async fn handle(config: Arc<AdminConfig>, routing: Arc<RoutingTable>, cx: Context) -> Result<(), Retry> {
    let reply = reload(&config, &routing, &cx).await;
    let body = serde_json::to_vec(&reply).expect("serializable reload reply");
    cx.emit_dispatch(cx.channel(), OUTCOME, Outcome::Status(Bytes::from(body)).encode());
    Ok(())
}

async fn reload(config: &AdminConfig, routing: &RoutingTable, cx: &Context) -> ReloadReply {
    let verify = || config.key.verify(cx.channel().0, cx.payload(), reload::now_ms());
    let Some(expected) = verify() else {
        return ReloadReply { status: 403, body: json!({"error":"invalid_reload_request"}) };
    };
    let Ok(bytes) = tokio::fs::read(&config.path).await else {
        return ReloadReply { status: 422, body: json!({"error":"config_unreadable"}) };
    };
    if verify().is_none() {
        return ReloadReply { status: 403, body: json!({"error":"expired_reload_request"}) };
    }
    if reload::fingerprint(&bytes) != expected {
        return ReloadReply { status: 409, body: json!({"error":"config_changed"}) };
    }
    match routing.apply(&bytes, &ProcessEnv) {
        Ok(result) => ReloadReply { status: 200, body: json!(result) },
        Err(ReloadError::Invalid(message)) => ReloadReply { status: 422, body: json!({"error":"invalid_config","message":message}) },
        Err(ReloadError::RestartRequired(fields)) => ReloadReply { status: 409, body: json!({"error":"restart_required","fields":fields}) },
    }
}
