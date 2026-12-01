//! The incremental observer of the id a state-producing response creates
//! (a Responses object or an uploaded file). Memory depends on nesting and
//! key length, never on the response length.

use apibond_config::valid_id;
use std::collections::HashSet;

#[derive(Clone, Copy, Default)]
pub enum Observe {
    #[default]
    Root,
    Chat,
    Messages,
    Responses,
    Items,
    Upload,
}

impl Observe {
    pub fn for_path(path: &str) -> Self {
        match path.split('?').next().unwrap_or_default() {
            "/v1/chat/completions" => Self::Chat,
            "/v1/messages" => Self::Messages,
            "/v1/responses" => Self::Responses,
            path if path.starts_with("/v1/uploads/") => Self::Upload,
            path if path.starts_with("/v1/conversations/") && path.ends_with("/items") => Self::Items,
            _ => Self::Root,
        }
    }

    fn matches(self, sse: bool, frames: &[Frame]) -> bool {
        let Some((last, path)) = frames.split_last() else { return false };
        if !last.object || last.expect_key {
            return false;
        }
        let at = |keys: &[&str]| path.len() == keys.len() && path.iter().zip(keys).all(|(frame, key)| if *key == "*" { !frame.object } else { frame.object && frame.key == *key });
        match last.key.as_str() {
            "id" if !sse && path.is_empty() => true,
            "id" => match self {
                Self::Root => sse && at(&["response"]),
                Self::Chat => path.is_empty() || at(&["choices", "*", "message", "audio"]) || at(&["choices", "*", "delta", "audio"]),
                Self::Messages => at(&["message"]) || at(&["container"]) || at(&["message", "container"]),
                Self::Responses => at(&["response"]) || at(&["output", "*"]) || at(&["response", "output", "*"]) || at(&["item"]) || at(&["conversation"]) || at(&["response", "conversation"]),
                Self::Items => at(&["data", "*"]),
                Self::Upload => at(&["file"]),
            },
            "file_id" => match self {
                Self::Messages => {
                    at(&["content", "*", "content", "*"])
                        || at(&["content_block", "content", "*"])
                        || at(&["message", "content", "*", "content", "*"])
                        || at(&["content", "*", "content", "content", "*"])
                        || at(&["content_block", "content", "content", "*"])
                }
                Self::Responses => {
                    at(&["output", "*", "content", "*", "annotations", "*"])
                        || at(&["response", "output", "*", "content", "*", "annotations", "*"])
                        || at(&["item", "content", "*", "annotations", "*"])
                        || at(&["annotation"])
                }
                _ => false,
            },
            "container_id" => matches!(self, Self::Responses) && (at(&["output", "*"]) || at(&["response", "output", "*"]) || at(&["item"])),
            _ => false,
        }
    }
}

#[derive(Default)]
struct Frame {
    object: bool,
    key: String,
    expect_key: bool,
}
#[derive(Default)]
pub struct IdProbe {
    sse: bool,
    observe: Observe,
    ids: HashSet<String>,
    line_prefix: Vec<u8>,
    line_data: bool,
    line_skip: bool,
    line_seen: bool,
    frames: Vec<Frame>,
    in_string: bool,
    escape: bool,
    string_buf: Vec<u8>,
    keep_string: bool,
    key_string: bool,
    wanted_string: bool,
    overflow: bool,
    disabled: bool,
}
impl IdProbe {
    pub fn new(sse: bool) -> Self {
        Self { sse, ..Default::default() }
    }
    pub fn for_response(sse: bool, observe: Observe) -> Self {
        Self { sse, observe, ..Default::default() }
    }

    pub fn visit(&mut self, chunk: &[u8], mut found: impl FnMut(String)) {
        if self.disabled {
            return;
        }
        for &b in chunk {
            let id = if self.sse { self.sse_byte(b) } else { self.json_byte(b) };
            if let Some(id) = id {
                if matches!(self.observe, Observe::Root) {
                    found(id);
                    self.disabled = true;
                    break;
                }
                if self.ids.len() < 4096 && !self.ids.contains(&id) {
                    self.ids.insert(id.clone());
                    found(id);
                }
            }
        }
    }

    pub fn feed(&mut self, chunk: &[u8]) -> Option<String> {
        if self.disabled {
            return None;
        }
        for &b in chunk {
            let found = if self.sse { self.sse_byte(b) } else { self.json_byte(b) };
            if let Some(id) = found {
                self.disabled = true;
                return Some(id);
            }
        }
        None
    }
    pub fn retained_bytes(&self) -> usize {
        self.line_prefix.capacity() + self.string_buf.capacity() + self.frames.capacity() * std::mem::size_of::<Frame>() + self.frames.iter().map(|f| f.key.capacity()).sum::<usize>()
    }
    fn reset_json(&mut self) {
        self.frames.clear();
        self.in_string = false;
        self.escape = false;
        self.string_buf.clear();
        self.disabled = false;
    }
    fn sse_byte(&mut self, b: u8) -> Option<String> {
        if b == b'\r' {
            return None;
        }
        if b == b'\n' {
            if !self.line_seen {
                self.reset_json();
            }
            self.line_seen = false;
            self.line_data = false;
            self.line_skip = false;
            self.line_prefix.clear();
            return self.json_byte(b'\n');
        }
        self.line_seen = true;
        if self.line_data {
            return self.json_byte(b);
        }
        if self.line_skip {
            return None;
        }
        self.line_prefix.push(b);
        if self.line_prefix == b"data:" {
            self.line_data = true;
            self.line_prefix.clear();
        } else if !b"data:".starts_with(&self.line_prefix) {
            self.line_skip = true;
            self.line_prefix.clear();
        }
        None
    }
    fn json_byte(&mut self, b: u8) -> Option<String> {
        if self.disabled {
            return None;
        }
        if self.in_string {
            if self.keep_string && !self.overflow {
                if self.string_buf.len() < 4096 {
                    self.string_buf.push(b);
                } else {
                    self.overflow = true;
                }
            }
            if self.escape {
                self.escape = false;
                return None;
            }
            if b == b'\\' {
                self.escape = true;
                return None;
            }
            if b != b'"' {
                return None;
            }
            self.in_string = false;
            if self.keep_string
                && !self.overflow
                && let Ok(s) = serde_json::from_slice::<String>(&self.string_buf)
            {
                if self.key_string {
                    if s.len() <= 256
                        && let Some(f) = self.frames.last_mut()
                    {
                        f.key = s;
                    }
                } else if self.wanted_string && valid_id(&s).is_ok() {
                    return Some(s);
                }
            }
            return None;
        }
        match b {
            b'"' => {
                self.in_string = true;
                self.escape = false;
                self.string_buf.clear();
                self.overflow = false;
                self.key_string = self.frames.last().is_some_and(|f| f.object && f.expect_key);
                self.wanted_string = !self.key_string && self.observe.matches(self.sse, &self.frames);
                self.keep_string = self.key_string || self.wanted_string;
                if self.keep_string {
                    self.string_buf.push(b'"');
                }
            }
            b'{' | b'[' => {
                if self.frames.len() >= 128 {
                    self.disabled = true;
                    return None;
                }
                self.frames.push(Frame { object: b == b'{', expect_key: b == b'{', ..Default::default() });
            }
            b'}' | b']' => {
                self.frames.pop();
            }
            b':' => {
                if let Some(f) = self.frames.last_mut() {
                    f.expect_key = false;
                }
            }
            b',' => {
                if let Some(f) = self.frames.last_mut()
                    && f.object
                {
                    f.expect_key = true;
                    f.key.clear();
                }
            }
            _ => (),
        }
        None
    }
}

#[cfg(test)]
mod tests;
