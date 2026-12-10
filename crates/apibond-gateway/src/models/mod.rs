//! The configured public model aliases.

use crate::errors::{ApiError, failure};
use apibond_config::{Api, Config};
use axum::http::{HeaderMap, Uri};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

pub fn response(config: &Config, uri: &Uri, headers: &HeaderMap) -> Result<Response, ApiError> {
    filtered_response(config, uri, headers, |_| true)
}

pub(crate) fn filtered_response(config: &Config, uri: &Uri, headers: &HeaderMap, allows: impl Fn(&str) -> bool) -> Result<Response, ApiError> {
    let anthropic = headers.contains_key("anthropic-version") || headers.contains_key("anthropic-beta");
    let mut data = Vec::new();
    for (alias, model) in config.public_models() {
        if !allows(alias) || !model.apis.iter().any(|api| (*api == Api::Anthropic) == anthropic) {
            continue;
        }
        let mut value =
            if anthropic { json!({"id":alias,"type":"model","display_name":alias,"created_at":"2026-11-11T00:00:00Z"}) } else { json!({"id":alias,"object":"model","created":0,"owned_by":"apibond"}) };
        value["apibond"] = json!({"apis":model.apis,"raw_enabled":model.raw_upstream_model.is_some(),"raw_upstream_model":model.raw_upstream_model});
        data.push(value);
    }
    if let Some(id) = uri.path().strip_prefix("/v1/models/") {
        let id = form_urlencoded::parse(format!("id={}", id.replace('+', "%2B").replace('&', "%26")).as_bytes()).next().map(|(_, value)| value.into_owned()).unwrap_or_default();
        return data.into_iter().find(|model| model["id"] == id).map(|model| axum::Json(model).into_response()).ok_or_else(|| failure(404, "unknown public model"));
    }
    if !anthropic {
        return Ok(axum::Json(json!({"object":"list","data":data})).into_response());
    }
    let mut limit = 20;
    let mut start = 0;
    let mut end = data.len();
    for (key, value) in form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes()) {
        match key.as_ref() {
            "limit" => limit = value.parse::<usize>().ok().filter(|limit| (1..=1000).contains(limit)).ok_or_else(|| failure(400, "invalid model limit"))?,
            "after_id" => start = cursor(&data, &value)? + 1,
            "before_id" => end = cursor(&data, &value)?,
            _ => {}
        }
    }
    if start > end {
        return Err(failure(400, "invalid model cursor range"));
    }
    let has_more = end - start > limit;
    let data = &data[start..(start + limit).min(end)];
    Ok(axum::Json(json!({"data":data,"has_more":has_more,"first_id":data.first().and_then(|v|v.get("id")),"last_id":data.last().and_then(|v|v.get("id"))})).into_response())
}

fn cursor(data: &[Value], id: &str) -> Result<usize, ApiError> {
    data.iter().position(|model| model["id"] == id).ok_or_else(|| failure(400, "unknown model cursor"))
}
