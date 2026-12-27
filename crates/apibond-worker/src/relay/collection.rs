//! Global pagination for collections whose objects can live on different backends.

use super::{Relay, RouteError, Scope, to_header_map};
use crate::routing::Backend;
use apibond_config::{Api, InboundAuth};
use apibond_wire::{CallHead, Fragment, Headers, Outcome, ResponseHead};
use axum::http::HeaderMap;
use bytes::{Bytes, BytesMut};
use futures_util::{StreamExt, stream};
use reqwest::Url;
use ruvent_client::worker::Context;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

pub async fn list(relay: &Relay, cx: &Context, run: [u8; 16], call: &CallHead, headers: &Headers, scope: Scope, deadline: Instant) -> Result<Option<Outcome>, RouteError> {
    if call.method != "GET" || call.explicit.is_some() {
        return Ok(None);
    }
    let url = Url::parse(&format!("http://localhost{}", call.path_query)).map_err(|_| RouteError::new(400, "invalid collection URL"))?;
    let path = url.path();
    if !matches!(path, "/v1/chat/completions" | "/v1/files" | "/v1/messages/batches") {
        return Ok(None);
    }
    let anthropic = call.api == Api::Anthropic;
    let (after_key, before_key) = if anthropic { ("after_id", "before_id") } else { ("after", "before") };
    let mut after = None;
    let mut before = None;
    let max_limit = if path == "/v1/files" && !anthropic {
        10_000
    } else if anthropic {
        1000
    } else {
        100
    };
    let mut limit = if path == "/v1/files" && !anthropic { 10_000 } else { 20 };
    let mut ascending = false;
    let mut model_filter = None;
    let mut query = Vec::new();
    for (key, value) in url.query_pairs() {
        match key.as_ref() {
            key if key == after_key => after = Some(value.into_owned()),
            key if key == before_key && anthropic => before = Some(value.into_owned()),
            "limit" => limit = value.parse::<usize>().ok().filter(|limit| (1..=max_limit).contains(limit)).ok_or_else(|| RouteError::new(400, "invalid collection limit"))?,
            "order" if !anthropic => {
                ascending = match value.as_ref() {
                    "asc" => true,
                    "desc" => false,
                    _ => return Err(RouteError::new(400, "invalid collection order")),
                };
                query.push((key.into_owned(), value.into_owned()));
            }
            "model" if path == "/v1/chat/completions" => model_filter = Some(value.into_owned()),
            _ => query.push((key.into_owned(), value.into_owned())),
        }
    }
    if after.is_some() && before.is_some() {
        return Err(RouteError::new(400, "choose one collection cursor"));
    }
    let alias = model_filter.as_deref().or(call.alias.as_deref());
    let routing = relay.routing.snapshot();
    let pool = alias.map(|alias| routing.pools.get(alias).ok_or_else(|| RouteError::new(404, "unknown public model"))).transpose()?;
    let mut sources = BTreeMap::new();
    for p in pool.into_iter().chain(routing.pools.values().filter(|_| pool.is_none())) {
        for binding in &p.bindings {
            let backend = &routing.backends[binding.backend];
            if backend.config.auth.scheme != apibond_config::AuthScheme::ModuToken && backend.config.apis.contains(&call.api) {
                sources.entry(binding.backend).or_insert_with(|| (p.alias.clone(), binding.model.clone(), backend.clone()));
            }
        }
    }
    let isolated = matches!(&routing.config.inbound_auth, InboundAuth::Keys { key_envs } if key_envs.len() > 1);
    if sources.len() <= 1 && model_filter.is_none() && !isolated {
        return Ok(None);
    }
    let headers = to_header_map(headers);
    let stop_after = if after.is_some() || before.is_some() || isolated { None } else { Some(limit + 1) };
    let bytes_per_source = routing.config.limits.max_json_bytes / sources.len().max(1);
    let mut fetches = stream::iter(sources.into_iter().map(|(index, (alias, model, backend))| {
        let mut query = query.clone();
        if model_filter.is_some() {
            query.push(("model".into(), model.clone()));
        }
        let headers = headers.clone();
        async move {
            let objects = fetch(relay, &backend, call.api, headers, path, query, after_key, stop_after, bytes_per_source, deadline).await?;
            Ok::<_, RouteError>((index, alias, objects))
        }
    }))
    .buffer_unordered(8);
    let mut objects: BTreeMap<String, (usize, String, Value)> = BTreeMap::new();
    let mut supported = false;
    while let Some(result) = fetches.next().await {
        let (index, alias, Some(batch)) = result? else { continue };
        supported = true;
        for value in batch {
            let id = value["id"].as_str().ok_or_else(|| RouteError::new(502, "upstream list entry has no ID"))?;
            let owner = routing.owner(scope, call.api.provider(), id);
            let owner_index = owner.as_ref().and_then(|owner| routing.owner_index(owner));
            if isolated && owner_index != Some(index) {
                continue;
            }
            let entry = objects.entry(id.to_owned());
            match entry {
                std::collections::btree_map::Entry::Vacant(slot) => {
                    slot.insert((index, alias.clone(), value));
                }
                std::collections::btree_map::Entry::Occupied(mut slot) => {
                    let (previous, _, same_id) = slot.get();
                    if same_id != &value && owner.is_none() {
                        return Err(RouteError::new(409, "collection ID matches distinct upstream objects"));
                    }
                    if owner_index.map_or(index < *previous, |owner| owner == index) {
                        slot.insert((index, alias.clone(), value));
                    }
                }
            }
        }
    }
    if !supported {
        return Err(RouteError::new(404, "no configured backend serves this collection"));
    }
    let mut rows = objects.into_values().collect::<Vec<_>>();
    rows.sort_by_cached_key(|(_, _, row)| (date(row), row["id"].as_str().unwrap_or_default().to_owned()));
    if !ascending {
        rows.reverse();
    }
    let position = |cursor: &str| rows.iter().position(|(_, _, row)| row["id"] == cursor).ok_or_else(|| RouteError::new(400, "unknown collection cursor"));
    let (start, end) = if let Some(cursor) = before {
        let end = position(&cursor)?;
        (end.saturating_sub(limit), end)
    } else {
        let start = after.as_deref().map(position).transpose()?.map_or(0, |n| n + 1);
        (start, (start + limit).min(rows.len()))
    };
    let has_more = if before_key == "before_id" && url.query_pairs().any(|(key, _)| key == before_key) { start > 0 } else { end < rows.len() };
    let data = rows[start..end]
        .iter()
        .map(|(index, alias, row)| {
            if let Some(id) = row["id"].as_str()
                && routing.owner(scope, call.api.provider(), id).is_none()
            {
                routing.remember(scope, call.api.provider(), id.to_owned(), alias, *index);
            }
            row
        })
        .collect::<Vec<_>>();
    let first = data.first().and_then(|row| row.get("id"));
    let last = data.last().and_then(|row| row.get("id"));
    let mut response = json!({"data":data,"has_more":has_more,"first_id":first,"last_id":last});
    if !anthropic {
        response["object"] = json!("list");
    }
    let body = serde_json::to_vec(&response).map_err(|_| RouteError::new(502, "cannot encode collection response"))?;
    Ok(Some(send(relay, cx, run, body).await))
}

fn date(row: &Value) -> String {
    row["created"].as_u64().or_else(|| row["created_at"].as_u64()).map(|n| format!("{n:020}")).or_else(|| row["created_at"].as_str().map(str::to_owned)).unwrap_or_default()
}

#[allow(clippy::too_many_arguments)]
async fn fetch(
    relay: &Relay,
    backend: &Arc<Backend>,
    api: Api,
    mut headers: HeaderMap,
    path: &str,
    mut query: Vec<(String, String)>,
    cursor_key: &str,
    stop_after: Option<usize>,
    byte_budget: usize,
    deadline: Instant,
) -> Result<Option<Vec<Value>>, RouteError> {
    if !backend.available() {
        return Err(RouteError::new(503, "a collection backend is unavailable"));
    }
    let capacity = backend.reserve().ok_or_else(|| RouteError::new(503, "a collection backend is at capacity"))?;
    backend.auth_headers(api, &mut headers);
    headers.insert("accept-encoding", axum::http::HeaderValue::from_static("identity"));
    let base = backend.url(path);
    let page_size = stop_after.unwrap_or(100).clamp(1, 100);
    query.push(("limit".into(), page_size.to_string()));
    let mut result = Vec::new();
    let mut remaining = byte_budget;
    let mut cursors = HashSet::new();
    loop {
        let time = deadline.saturating_duration_since(Instant::now());
        let mut url = Url::parse(&base).map_err(|_| RouteError::new(502, "invalid collection backend URL"))?;
        url.query_pairs_mut().extend_pairs(&query);
        let response = relay.client.get(url).headers(headers.clone()).timeout(time).send().await.map_err(|error| {
            if error.is_request() || error.is_connect() || error.is_timeout() {
                capacity.failed();
            }
            RouteError::new(if error.is_timeout() { 504 } else { 502 }, "collection backend request failed")
        })?;
        let status = response.status();
        capacity.observe_status(status);
        if matches!(status.as_u16(), 404 | 405 | 501) && result.is_empty() {
            return Ok(None);
        }
        if !status.is_success() {
            return Err(RouteError::new(status.as_u16(), "collection backend rejected the list request"));
        }
        let mut chunks = response.bytes_stream();
        let mut body = BytesMut::new();
        while let Some(chunk) = chunks.next().await {
            let chunk = chunk.map_err(|_| {
                capacity.failed();
                RouteError::new(502, "collection backend body failed")
            })?;
            remaining = remaining.checked_sub(chunk.len()).ok_or_else(|| RouteError::new(502, "collection response exceeded the proxy byte budget"))?;
            body.extend_from_slice(&chunk);
        }
        let mut page: Value = serde_json::from_slice(&body).map_err(|_| RouteError::new(502, "collection backend returned invalid JSON"))?;
        let data = page.get_mut("data").and_then(Value::as_array_mut).ok_or_else(|| RouteError::new(502, "collection backend returned no data array"))?;
        let cursor = data.last().and_then(|value| value["id"].as_str()).map(str::to_owned);
        result.append(data);
        if stop_after.is_some_and(|n| result.len() >= n) || page["has_more"] != true {
            return Ok(Some(result));
        }
        let cursor = cursor.filter(|id| cursors.insert(id.clone())).ok_or_else(|| RouteError::new(502, "collection backend repeated or omitted its cursor"))?;
        query.retain(|(key, _)| key != cursor_key);
        query.push((cursor_key.into(), cursor));
    }
}

async fn send(relay: &Relay, cx: &Context, run: [u8; 16], body: Vec<u8>) -> Outcome {
    let head = ResponseHead { status: 200, backend: "apibond".into() };
    let headers = vec![("content-type".into(), b"application/json".to_vec())];
    if body.len() <= relay.events.inline_response_bytes {
        return Outcome::Complete { head, headers, body: Bytes::from(body) };
    }
    let mut sent = 0;
    let mut stream = relay.replies.stream(cx).await;
    let mut fragments =
        std::iter::once(Fragment::head_for_run(run, 0, &head, &headers)).chain(body.chunks(relay.events.fragment_bytes).enumerate().map(|(i, bytes)| Fragment::body_for_run(run, i as u32 + 1, bytes)));
    for payload in &mut fragments {
        if stream.fragment(payload).await.is_err() {
            return Outcome::Abort { fragments: sent, message: "collection response connection changed".into() };
        }
        sent += 1;
    }
    if stream.committed().await { Outcome::End { fragments: sent } } else { Outcome::Abort { fragments: 0, message: "event server did not confirm the collection".into() } }
}
