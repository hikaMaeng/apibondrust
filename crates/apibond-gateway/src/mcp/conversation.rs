use super::HostedTool;
use super::profiles::Profile;
use crate::Gateway;
use crate::errors::{ApiError, failure};
use crate::tokens::Access;
use axum::body::{Body, to_bytes};
use axum::extract::Request;
use axum::http::request::Parts;
use axum::http::{HeaderValue, header};
use axum::response::Response;
use bytes::Bytes;
use futures_util::StreamExt;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use tokio::sync::OwnedSemaphorePermit;

mod stream;

const MAX_ROUNDS: usize = 8;
const MAX_CALLS: usize = 32;
const MAX_ROUND_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Copy)]
pub(crate) enum Protocol {
    Responses,
    Chat,
    Messages,
}

impl Protocol {
    pub(crate) fn for_path(path: &str) -> Option<Self> {
        match path {
            "/v1/responses" => Some(Self::Responses),
            "/v1/chat/completions" => Some(Self::Chat),
            "/v1/messages" => Some(Self::Messages),
            _ => None,
        }
    }
}

pub(crate) struct ManagedRequest {
    pub(crate) protocol: Protocol,
    pub(crate) profile: Arc<Profile>,
    pub(crate) parts: Parts,
    pub(crate) data: Bytes,
    pub(crate) session: String,
    pub(crate) issued: Option<String>,
    pub(crate) permit: OwnedSemaphorePermit,
    pub(crate) input_budget: Option<OwnedSemaphorePermit>,
}

impl ManagedRequest {
    pub(crate) async fn run(self, gw: Arc<Gateway>, access: &Access) -> Result<Response, ApiError> {
        let Self { protocol, profile, mut parts, data, session, issued, permit, input_budget } = self;
        if let Ok(session) = HeaderValue::from_str(&session) {
            parts.headers.insert("x-apibond-session-id", session);
        }
        let mut input: Value = serde_json::from_slice(&data).map_err(|_| failure(400, "invalid JSON body for MCP"))?;
        let choice = &input["tool_choice"];
        if choice == "none" || choice["type"] == "none" {
            drop(input);
            drop(input_budget);
            let response = crate::dispatch::mcp_round(gw, request(&parts, data), access).await?;
            return Ok(keep_permits(response, issued, permit, None));
        }
        let specs = profile.tools().await?;
        if specs.is_empty() {
            drop(input);
            drop(input_budget);
            let response = crate::dispatch::mcp_round(gw, request(&parts, data), access).await?;
            return Ok(keep_permits(response, issued, permit, None));
        }
        let reply_limit = MAX_ROUND_BYTES.min(gw.config.limits.buffered_json_budget_bytes / 8);
        let reply_budget = gw.buffer.clone().try_acquire_many_owned((reply_limit * 3) as u32).map_err(|_| failure(503, "buffered JSON memory budget exhausted for MCP"))?;
        parts.headers.insert(header::ACCEPT_ENCODING, HeaderValue::from_static("identity"));
        drop(data);
        let mut tools = BTreeMap::new();
        let root = input.as_object_mut().ok_or_else(|| failure(400, "MCP inference body must be a JSON object"))?;
        add_tools(root, protocol, specs, &mut tools)?;
        let mut executed = BTreeSet::new();
        for turn in 0..=MAX_ROUNDS {
            let bytes = serde_json::to_vec(&input).map_err(|_| failure(500, "could not encode MCP inference request"))?;
            if bytes.len() > gw.config.limits.max_json_bytes {
                return Err(failure(413, "MCP-augmented inference exceeds the JSON request limit"));
            }
            let response = crate::dispatch::mcp_round(gw.clone(), request(&parts, bytes.into()), access).await?;
            if !response.status().is_success() {
                return Ok(keep_permits(response, issued, permit, Some(reply_budget)));
            }
            let (head, body) = response.into_parts();
            let sse = head.headers.get(header::CONTENT_TYPE).and_then(|value| value.to_str().ok()).is_some_and(|value| value.starts_with("text/event-stream"));
            let bytes = to_bytes(body, reply_limit).await.map_err(|_| failure(502, "could not read the inference reply for MCP within the response limit"))?;
            let result = if sse { stream::final_state(protocol, &bytes)? } else { serde_json::from_slice(&bytes).map_err(|_| failure(502, "invalid inference reply JSON for MCP"))? };
            let calls = Calls::from_response(protocol, &result);
            let own: Vec<_> = calls.iter().filter(|call| call.name.is_some_and(|name| tools.contains_key(name))).collect();
            if own.is_empty() {
                let response = Response::from_parts(head, Body::from(bytes));
                return Ok(keep_permits(response, issued, permit, Some(reply_budget)));
            }
            let mut next = NextInput::new(protocol, &mut input, &result, calls.len() == own.len())?;
            if turn == MAX_ROUNDS || executed.len() + own.len() > MAX_CALLS {
                return Err(failure(502, "MCP inference tool limit reached"));
            }
            let backend = head.headers.get("x-apibond-backend").cloned().ok_or_else(|| failure(502, "MCP tool call came from an unknown inference backend"))?;
            parts.headers.insert("x-apibond-backend", backend);
            let mut batch = Vec::with_capacity(own.len());
            for call in own {
                let (name, id, arguments) = call.validate()?;
                if !executed.insert(id.to_owned()) {
                    return Err(failure(502, "inference repeated an MCP tool call identifier"));
                }
                batch.push((&tools[name], id, arguments));
            }
            for (tool, id, arguments) in batch {
                let (text, is_error) = tool.call(arguments).await;
                next.add(id, text, is_error);
            }
            next.finish();
            let choice = &input["tool_choice"];
            if choice == "required" || matches!(choice["type"].as_str(), Some("any" | "tool" | "function")) {
                input["tool_choice"] = match protocol {
                    Protocol::Messages => json!({"type":"auto"}),
                    _ => json!("auto"),
                };
            }
        }
        unreachable!("tool round loop returns at its limit")
    }
}

fn request(parts: &Parts, bytes: Bytes) -> Request {
    let mut request = Request::new(Body::from(bytes.clone()));
    *request.method_mut() = parts.method.clone();
    *request.uri_mut() = parts.uri.clone();
    *request.version_mut() = parts.version;
    *request.headers_mut() = parts.headers.clone();
    request.headers_mut().insert(header::CONTENT_LENGTH, HeaderValue::from_str(&bytes.len().to_string()).unwrap());
    request
}

fn keep_permits(mut response: Response, issued: Option<String>, permit: OwnedSemaphorePermit, budget: Option<OwnedSemaphorePermit>) -> Response {
    if let Some(value) = issued.and_then(|value| HeaderValue::from_str(&value).ok()) {
        response.headers_mut().insert("x-apibond-session-id", value);
    }
    let body = std::mem::take(response.body_mut());
    *response.body_mut() = Body::from_stream(async_stream::stream! {
        let (_permit, _budget) = (permit, budget);
        let mut body = body.into_data_stream();
        while let Some(chunk) = body.next().await {
            yield chunk;
        }
    });
    response
}

fn add_tools(root: &mut Map<String, Value>, protocol: Protocol, specs: Vec<HostedTool>, installed: &mut BTreeMap<String, HostedTool>) -> Result<(), ApiError> {
    let entries = root.entry("tools").or_insert(Value::Null);
    if entries.is_null() {
        *entries = json!([]);
    }
    let entries = entries.as_array_mut().ok_or_else(|| failure(400, "tools must be an array for MCP inference"))?;
    let reserved: BTreeSet<String> = entries
        .iter()
        .filter_map(|tool| match protocol {
            Protocol::Chat => tool["function"]["name"].as_str(),
            Protocol::Responses | Protocol::Messages => tool["name"].as_str(),
        })
        .map(str::to_owned)
        .collect();
    for spec in specs {
        if reserved.contains(&spec.name) || installed.contains_key(&spec.name) {
            return Err(failure(400, "tool name conflicts with a configured MCP tool"));
        }
        entries.push(spec.definition(protocol));
        installed.insert(spec.name.clone(), spec);
    }
    Ok(())
}

struct Call<'a> {
    name: Option<&'a str>,
    id: Option<&'a str>,
    arguments: &'a Value,
}

impl Call<'_> {
    fn validate(&self) -> Result<(&str, &str, Map<String, Value>), ApiError> {
        let name = self.name.ok_or_else(|| failure(502, "MCP tool call has no name"))?;
        let id = self.id.filter(|id| !id.is_empty()).ok_or_else(|| failure(502, "MCP tool call has no identifier"))?;
        let arguments = match self.arguments {
            Value::String(value) => serde_json::from_str(value).ok(),
            Value::Object(value) => Some(value.clone()),
            _ => None,
        }
        .ok_or_else(|| failure(502, "MCP tool call arguments must be a JSON object"))?;
        Ok((name, id, arguments))
    }
}

struct Calls;

impl Calls {
    fn from_response(protocol: Protocol, result: &Value) -> Vec<Call<'_>> {
        fn list(value: &Value) -> &[Value] {
            value.as_array().map_or(&[], Vec::as_slice)
        }
        match protocol {
            Protocol::Responses => list(&result["output"])
                .iter()
                .filter(|item| item["type"] == "function_call")
                .map(|item| Call { name: item["name"].as_str(), id: item["call_id"].as_str(), arguments: &item["arguments"] })
                .collect(),
            Protocol::Chat => list(&result["choices"])
                .iter()
                .flat_map(|choice| list(&choice["message"]["tool_calls"]))
                .map(|item| Call { name: item["function"]["name"].as_str(), id: item["id"].as_str(), arguments: &item["function"]["arguments"] })
                .collect(),
            Protocol::Messages => {
                list(&result["content"]).iter().filter(|item| item["type"] == "tool_use").map(|item| Call { name: item["name"].as_str(), id: item["id"].as_str(), arguments: &item["input"] }).collect()
            }
        }
    }
}

enum NextInput<'a> {
    Responses(&'a mut Vec<Value>),
    Chat(&'a mut Vec<Value>),
    Messages(&'a mut Vec<Value>, Vec<Value>),
}

impl<'a> NextInput<'a> {
    fn new(protocol: Protocol, input: &'a mut Value, result: &Value, only_hosted: bool) -> Result<Self, ApiError> {
        if !only_hosted {
            return Err(failure(409, "inference chose both caller tools and hosted MCP tools in one round"));
        }
        match protocol {
            Protocol::Responses => {
                if result["status"] != "completed" {
                    return Err(failure(502, "incomplete Responses result contained an MCP tool call"));
                }
                if input["store"] == false {
                    let mut items = match input["input"].take() {
                        Value::Null => Vec::new(),
                        Value::String(text) => vec![json!({"role":"user","content":text})],
                        Value::Array(items) => items,
                        _ => return Err(failure(400, "invalid Responses input for hosted MCP")),
                    };
                    let output = result["output"].as_array().ok_or_else(|| failure(502, "Responses reply is missing output items"))?;
                    items.extend(output.iter().cloned());
                    input["input"] = Value::Array(items);
                } else {
                    let id = result["id"].as_str().filter(|id| !id.is_empty()).ok_or_else(|| failure(502, "Responses tool round has no response ID"))?;
                    input["previous_response_id"] = json!(id);
                    input["input"] = json!([]);
                }
                Ok(Self::Responses(input["input"].as_array_mut().expect("array assigned")))
            }
            Protocol::Chat => {
                if result["choices"].as_array().is_none_or(|choices| choices.len() != 1) || result["choices"][0]["finish_reason"] != "tool_calls" {
                    return Err(failure(502, "MCP Chat reply must complete a single tool-calling choice"));
                }
                let message = result["choices"][0]["message"].clone();
                let messages = input["messages"].as_array_mut().ok_or_else(|| failure(400, "Chat request has no messages array"))?;
                messages.push(message);
                Ok(Self::Chat(messages))
            }
            Protocol::Messages => {
                if result["stop_reason"] != "tool_use" {
                    return Err(failure(502, "incomplete Messages result contained an MCP tool call"));
                }
                let content = result["content"].as_array().ok_or_else(|| failure(502, "Messages reply has no content"))?;
                let messages = input["messages"].as_array_mut().ok_or_else(|| failure(400, "Messages request has no messages array"))?;
                messages.push(json!({"role":"assistant","content":content}));
                Ok(Self::Messages(messages, Vec::new()))
            }
        }
    }

    fn add(&mut self, id: &str, text: String, is_error: bool) {
        let error_prefix = if is_error { "MCP tool error: " } else { "" };
        match self {
            Self::Responses(items) => items.push(json!({"type":"function_call_output","call_id":id,"output":format!("{error_prefix}{text}")})),
            Self::Chat(messages) => messages.push(json!({"role":"tool","tool_call_id":id,"content":format!("{error_prefix}{text}")})),
            Self::Messages(_, outputs) => outputs.push(json!({"type":"tool_result","tool_use_id":id,"content":text,"is_error":is_error})),
        }
    }

    fn finish(self) {
        if let Self::Messages(messages, outputs) = self {
            messages.push(json!({"role":"user","content":outputs}));
        }
    }
}
