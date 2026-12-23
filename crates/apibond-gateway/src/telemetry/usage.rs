use serde_json::Value;
use std::collections::VecDeque;

const LIMIT: usize = 4096;

#[derive(Clone, Copy)]
pub(super) enum Format {
    Chat { single_completion: bool },
    Responses,
    Messages,
}

impl Format {
    pub(super) fn for_path(path: &str, single_completion: bool) -> Option<Self> {
        match path {
            "/v1/chat/completions" => Some(Self::Chat { single_completion }),
            "/v1/responses" => Some(Self::Responses),
            "/v1/messages" => Some(Self::Messages),
            _ => None,
        }
    }
}

// Preserve only a small tail. Decode it on the admin drain, outside request processing.
pub(super) struct Tail {
    format: Format,
    stream: bool,
    clipped: bool,
    bytes: VecDeque<u8>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Usage {
    pub tokens: Option<u64>,
    pub input: Option<u64>,
    pub failed: bool,
    pub ended: bool,
}

impl Tail {
    pub(super) fn new(format: Format, content_type: &str) -> Option<Self> {
        let mime = content_type.split(';').next().unwrap_or("").trim();
        if !matches!(mime, "text/event-stream" | "application/json") {
            return None;
        }
        Some(Self { format, stream: mime == "text/event-stream", clipped: false, bytes: VecDeque::new() })
    }

    pub(super) fn append(&mut self, data: &[u8]) {
        let data = if data.len() >= LIMIT {
            self.clipped |= data.len() > LIMIT || !self.bytes.is_empty();
            self.bytes.clear();
            &data[data.len() - LIMIT..]
        } else {
            let excess = (self.bytes.len() + data.len()).saturating_sub(LIMIT);
            if excess > 0 {
                self.clipped = true;
                self.bytes.drain(..excess);
            }
            data
        };
        if self.bytes.capacity() == 0 {
            self.bytes.reserve_exact(LIMIT);
        }
        self.bytes.extend(data);
    }

    pub(super) fn read(mut self) -> Usage {
        let bytes = self.bytes.make_contiguous();
        if !self.stream {
            let mut input = None;
            let tokens = if self.clipped {
                count_json_suffix(self.format, bytes, &mut input)
            } else {
                serde_json::from_slice(bytes).ok().and_then(|value| {
                    input = input_count(self.format, &value);
                    count(self.format, &value).or_else(|| timing_count(self.format, &value, "chat.completion"))
                })
            };
            return Usage { tokens, input, ..Usage::default() };
        }
        let mut result = Usage::default();
        let mut timed_tokens = None;
        let mut data = Vec::new();
        let mut discard = self.clipped;
        // An SSE event is dispatched only after its terminating blank line.
        for line in bytes.split_inclusive(|&byte| byte == b'\n') {
            let Some(line) = line.strip_suffix(b"\n") else { break };
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            if line.is_empty() {
                if !discard {
                    if matches!(self.format, Format::Chat { .. }) && data == b"[DONE]" {
                        result.ended = true;
                    } else if let Ok(value) = serde_json::from_slice::<Value>(&data) {
                        let event_type = value["type"].as_str();
                        result.failed |= matches!(event_type, Some("error" | "response.failed")) || value["error"].is_object();
                        let source = match (self.format, event_type) {
                            (Format::Responses, Some("response.completed" | "response.incomplete")) => &value["response"],
                            (Format::Messages, Some("message_start")) => &value["message"],
                            (Format::Chat { .. }, _) | (Format::Messages, Some("message_delta")) => &value,
                            _ => &Value::Null,
                        };
                        result.input = input_count(self.format, source).or(result.input);
                        let sample = match (self.format, event_type) {
                            (Format::Chat { .. }, _) => {
                                timed_tokens = timing_count(self.format, &value, "chat.completion.chunk").or(timed_tokens);
                                count(self.format, &value)
                            }
                            (Format::Responses, Some("response.completed" | "response.incomplete")) => {
                                result.ended = true;
                                count(self.format, &value["response"])
                            }
                            (Format::Messages, Some("message_delta")) => count(self.format, &value),
                            (Format::Messages, Some("message_stop")) => {
                                result.ended = true;
                                None
                            }
                            _ => None,
                        };
                        result.tokens = sample.or(result.tokens);
                    }
                }
                discard = false;
                data.clear();
            } else if !discard && let Some(part) = line.strip_prefix(b"data:") {
                if !data.is_empty() {
                    data.push(b'\n');
                }
                data.extend_from_slice(part.strip_prefix(b" ").unwrap_or(part));
            }
        }
        result.tokens = result.tokens.or(timed_tokens);
        result
    }
}

fn count_json_suffix(format: Format, bytes: &[u8], input: &mut Option<u64>) -> Option<u64> {
    const KEY: &[u8] = b"\"usage\"";
    let mut candidate = Vec::with_capacity(bytes.len() + 1);
    // Rebuild the object from this field to its closing brace. Usage nested
    // inside another object leaves unmatched closing delimiters and is rejected.
    for (offset, _) in bytes.windows(KEY.len()).enumerate().rev().filter(|(_, window)| *window == KEY).take(4) {
        candidate.clear();
        candidate.push(b'{');
        candidate.extend_from_slice(&bytes[offset..]);
        if let Ok(value) = serde_json::from_slice(&candidate) {
            *input = input_count(format, &value);
            return count(format, &value);
        }
    }
    None
}

fn input_count(format: Format, value: &Value) -> Option<u64> {
    let key = if matches!(format, Format::Chat { .. }) { "prompt_tokens" } else { "input_tokens" };
    value["usage"][key].as_u64()
}

fn count(format: Format, value: &Value) -> Option<u64> {
    let key = match format {
        Format::Chat { .. } => "completion_tokens",
        Format::Responses | Format::Messages => "output_tokens",
    };
    value["usage"][key].as_u64()
}

// Some compatible servers report a completed choice's decoded token count
// in timings even when the client did not ask for an OpenAI usage chunk.
fn timing_count(format: Format, value: &Value, object: &str) -> Option<u64> {
    if !matches!(format, Format::Chat { single_completion: true }) || value["object"] != object {
        return None;
    }
    let [choice] = value["choices"].as_array()?.as_slice() else { return None };
    if choice["index"].as_u64() != Some(0) || choice["finish_reason"].as_str()?.is_empty() {
        return None;
    }
    value["timings"]["predicted_n"].as_u64()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_usage_can_span_chunks_and_precede_done() {
        let mut tail = Tail::new(Format::Chat { single_completion: true }, "text/event-stream; charset=utf-8").unwrap();
        tail.append(&vec![b'x'; LIMIT * 2]);
        tail.append(b"\r\n\r\ndata: {\"choices\":[],\"us");
        tail.append(b"age\":{\"prompt_tokens\":14,\"completion_tokens\":31}}\r\n\r\ndata: [DONE]\r\n\r\n");
        assert_eq!(tail.read(), Usage { input: Some(14), tokens: Some(31), ended: true, failed: false });
    }

    #[test]
    fn responses_and_messages_use_protocol_specific_events() {
        let mut tail = Tail::new(Format::Responses, "text/event-stream").unwrap();
        tail.append(b"data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"output_tokens\":12}}}\n\n");
        assert_eq!(tail.read(), Usage { input: None, tokens: Some(12), ended: true, failed: false });
        let mut tail = Tail::new(Format::Messages, "text/event-stream").unwrap();
        tail.append(
            b"data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":8}}\n\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":13}}\n\ndata: {\"type\":\"message_stop\"}\n\n",
        );
        assert_eq!(tail.read(), Usage { input: None, tokens: Some(13), ended: true, failed: false });
    }

    #[test]
    fn incomplete_event_does_not_supply_usage() {
        let mut tail = Tail::new(Format::Chat { single_completion: true }, "text/event-stream").unwrap();
        tail.append(b"data: {\"usage\":{\"completion_tokens\":31}}\n");
        assert_eq!(tail.read(), Usage::default());
    }

    #[test]
    fn explicit_usage_takes_precedence_over_a_terminal_timing_count() {
        let mut tail = Tail::new(Format::Chat { single_completion: true }, "text/event-stream").unwrap();
        tail.append(b"data: {\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"finish_reason\":\"stop\"}],\"timings\":{\"predicted_n\":4}}\n\n");
        tail.append(b"data: {\"choices\":[],\"usage\":{\"completion_tokens\":3}}\n\ndata: [DONE]\n\n");
        assert_eq!(tail.read().tokens, Some(3));
    }

    #[test]
    fn a_partial_timing_sample_is_not_used() {
        let mut tail = Tail::new(Format::Chat { single_completion: true }, "text/event-stream").unwrap();
        tail.append(b"data: {\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"finish_reason\":null}],\"timings\":{\"predicted_n\":2}}\n\ndata: [DONE]\n\n");
        assert_eq!(tail.read().tokens, None);
    }

    #[test]
    fn long_json_supports_top_level_usage_at_the_end() {
        let content = "x".repeat(LIMIT * 2);
        let valid = serde_json::json!({"content": content, "usage": {"completion_tokens": 31}});
        let nested = serde_json::json!({"content": content, "z": {"usage": {"completion_tokens": 88}}});
        let mut tail = Tail::new(Format::Chat { single_completion: true }, "application/json").unwrap();
        tail.append(&serde_json::to_vec(&valid).unwrap());
        assert_eq!(tail.read().tokens, Some(31));
        let mut tail = Tail::new(Format::Chat { single_completion: true }, "application/json").unwrap();
        tail.append(&serde_json::to_vec(&nested).unwrap());
        assert_eq!(tail.read().tokens, None);
    }
}
