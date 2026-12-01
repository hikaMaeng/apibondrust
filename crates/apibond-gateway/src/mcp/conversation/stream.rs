use super::Protocol;
use crate::errors::{ApiError, failure};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(super) fn final_state(protocol: Protocol, bytes: &[u8]) -> Result<Value, ApiError> {
    let text = std::str::from_utf8(bytes).map_err(|_| failure(502, "inference event stream is not UTF-8"))?;
    let mut payload = String::new();
    let mut state = StreamState::new(protocol);
    for line in text.lines().chain(std::iter::once("")) {
        if let Some(data) = line.strip_prefix("data:") {
            if !payload.is_empty() {
                payload.push('\n');
            }
            payload.push_str(data.strip_prefix(' ').unwrap_or(data));
        }
        if line.is_empty() && !payload.is_empty() {
            if payload.trim() != "[DONE]" {
                let event = serde_json::from_str(&payload).map_err(|_| failure(502, "invalid JSON in inference event stream"))?;
                state.event(event)?;
            }
            payload.clear();
        }
    }
    state.finish()
}

enum StreamState {
    Responses(Value),
    Chat(BTreeMap<u64, Choice>),
    Messages { content: BTreeMap<u64, Block>, stop: Value },
}

impl StreamState {
    fn new(protocol: Protocol) -> Self {
        match protocol {
            Protocol::Responses => Self::Responses(Value::Null),
            Protocol::Chat => Self::Chat(BTreeMap::new()),
            Protocol::Messages => Self::Messages { content: BTreeMap::new(), stop: Value::Null },
        }
    }

    fn event(&mut self, event: Value) -> Result<(), ApiError> {
        match self {
            Self::Responses(final_response) => {
                if matches!(event["type"].as_str(), Some("response.completed" | "response.incomplete" | "response.failed")) {
                    *final_response = event["response"].clone();
                }
            }
            Self::Chat(choices) => {
                for choice in event["choices"].as_array().into_iter().flatten() {
                    let index = order(&choice["index"])?;
                    choices.entry(index).or_default().append(choice)?;
                }
            }
            Self::Messages { content, stop } => match event["type"].as_str() {
                Some("content_block_start") => {
                    content.insert(order(&event["index"])?, Block { value: event["content_block"].clone(), arguments: String::new() });
                }
                Some("content_block_delta") => {
                    let block = content.get_mut(&order(&event["index"])?).ok_or_else(|| failure(502, "inference SSE content delta has no starting block"))?;
                    let delta = &event["delta"];
                    match delta["type"].as_str() {
                        Some("input_json_delta") => append(&mut block.arguments, &delta["partial_json"]),
                        Some("text_delta") => append_json(&mut block.value["text"], &delta["text"]),
                        Some("thinking_delta") => append_json(&mut block.value["thinking"], &delta["thinking"]),
                        Some("signature_delta") => append_json(&mut block.value["signature"], &delta["signature"]),
                        _ => {}
                    }
                }
                Some("message_delta") if !event["delta"]["stop_reason"].is_null() => *stop = event["delta"]["stop_reason"].clone(),
                _ => {}
            },
        }
        Ok(())
    }

    fn finish(self) -> Result<Value, ApiError> {
        match self {
            Self::Responses(response) => Ok(response),
            Self::Chat(choices) => {
                let choices = choices.into_values().map(Choice::finish).collect::<Vec<_>>();
                Ok(json!({"choices":choices}))
            }
            Self::Messages { content, stop } => {
                let content = content.into_values().map(Block::finish).collect::<Result<Vec<_>, _>>()?;
                Ok(json!({"content":content,"stop_reason":stop}))
            }
        }
    }
}

fn order(value: &Value) -> Result<u64, ApiError> {
    value.as_u64().filter(|&index| index < 128).ok_or_else(|| failure(502, "invalid inference SSE item index"))
}

#[derive(Default)]
struct Choice {
    text: String,
    reasoning: String,
    finish_reason: Value,
    calls: BTreeMap<u64, Call>,
}

#[derive(Default)]
struct Call {
    id: String,
    name: String,
    arguments: String,
}

impl Choice {
    fn append(&mut self, event: &Value) -> Result<(), ApiError> {
        if !event["finish_reason"].is_null() {
            self.finish_reason = event["finish_reason"].clone();
        }
        let delta = &event["delta"];
        append(&mut self.text, &delta["content"]);
        append(&mut self.reasoning, &delta["reasoning_content"]);
        for call in delta["tool_calls"].as_array().into_iter().flatten() {
            let item = self.calls.entry(order(&call["index"])?).or_default();
            append(&mut item.id, &call["id"]);
            append(&mut item.name, &call["function"]["name"]);
            append(&mut item.arguments, &call["function"]["arguments"]);
        }
        Ok(())
    }

    fn finish(self) -> Value {
        let calls: Vec<_> = self.calls.into_values().map(|call| json!({"type":"function","id":call.id,"function":{"name":call.name,"arguments":call.arguments}})).collect();
        let mut message = json!({"role":"assistant","content":self.text,"tool_calls":calls});
        if !self.reasoning.is_empty() {
            message["reasoning_content"] = json!(self.reasoning);
        }
        json!({"message":message,"finish_reason":self.finish_reason})
    }
}

fn append(target: &mut String, delta: &Value) {
    if let Some(delta) = delta.as_str() {
        target.push_str(delta);
    }
}

fn append_json(target: &mut Value, delta: &Value) {
    let mut text = target.as_str().unwrap_or_default().to_owned();
    append(&mut text, delta);
    *target = text.into();
}

struct Block {
    value: Value,
    arguments: String,
}

impl Block {
    fn finish(mut self) -> Result<Value, ApiError> {
        if !self.arguments.is_empty() {
            self.value["input"] = serde_json::from_str(&self.arguments).map_err(|_| failure(502, "invalid tool arguments in Messages event stream"))?;
        }
        Ok(self.value)
    }
}
