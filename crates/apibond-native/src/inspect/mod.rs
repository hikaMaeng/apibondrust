//! The routing metadata of a JSON request, read without re-encoding it:
//! duplicate keys are rejected, unknown fields stay opaque, and nothing but
//! the native content fields is walked.

use apibond_config::{Capability, Result, valid_id};
use apibond_wire::BatchModel;
use bytes::Bytes;
use serde::{
    Deserialize, Deserializer,
    de::{self, MapAccess, Visitor},
};
use serde_json::value::RawValue;
use std::{collections::HashSet, fmt, ops::Range};

pub struct Fields<'a>(pub Vec<(String, &'a RawValue)>);
impl<'de> Deserialize<'de> for Fields<'de> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct Object;
        impl<'de> Visitor<'de> for Object {
            type Value = Fields<'de>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a JSON object with unique keys")
            }
            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> std::result::Result<Self::Value, M::Error> {
                let mut fields = Vec::new();
                let mut seen = HashSet::new();
                while let Some(key) = map.next_key::<String>()? {
                    if key.len() > 512 || fields.len() >= 4096 {
                        return Err(de::Error::custom("too many or oversized JSON keys"));
                    }
                    if !seen.insert(key.clone()) {
                        return Err(de::Error::custom("duplicate decoded JSON key"));
                    }
                    fields.push((key, map.next_value::<&'de RawValue>()?));
                }
                Ok(Fields(fields))
            }
        }
        d.deserialize_map(Object)
    }
}
impl<'a> Fields<'a> {
    pub fn get(&self, key: &str) -> Option<&'a RawValue> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| *v)
    }
    pub fn string(&self, key: &str) -> Result<Option<String>> {
        match self.get(key) {
            None => Ok(None),
            Some(v) if v.get() == "null" => Ok(None),
            Some(v) => serde_json::from_str::<String>(v.get()).map(Some).map_err(|_| format!("{key} must be a string")),
        }
    }
}

#[derive(Default)]
pub struct Metadata {
    pub model: Option<String>,
    pub model_span: Option<Range<usize>>,
    pub session: Option<String>,
    pub previous: Option<String>,
    pub files: Vec<String>,
    pub untracked_state: bool,
    pub state: Vec<String>,
    pub capabilities: Vec<Capability>,
    pub batch_models: Vec<BatchModel>,
    pub store: bool,
    pub single_completion: bool,
}

impl Metadata {
    pub fn requires(&mut self, capability: Capability) {
        if !self.capabilities.contains(&capability) {
            self.capabilities.push(capability);
        }
    }
}

pub fn inspect(body: &Bytes, user_fallback: bool) -> Result<Metadata> {
    inspect_body(body, user_fallback, true)
}

pub fn inspect_embeddings(body: &Bytes, user_fallback: bool) -> Result<Metadata> {
    inspect_body(body, user_fallback, false)
}

pub fn inspect_batch(body: &Bytes) -> Result<Metadata> {
    let root: Fields<'_> = serde_json::from_slice(body).map_err(|error| format!("invalid batch JSON: {error}"))?;
    let requests = array_limit(root.get("requests").ok_or("batch requires requests")?, 100_000)?;
    if requests.is_empty() {
        return Err("invalid batch request count".into());
    }
    let mut meta = Metadata::default();
    for item in requests {
        let params = fields(item)?.get("params").ok_or("batch request requires params")?;
        let start = params.get().as_ptr() as usize - body.as_ptr() as usize;
        let inspected = inspect_body(&body.slice(start..start + params.get().len()), false, true)?;
        let alias = inspected.model.ok_or("batch request requires a model")?;
        let span = inspected.model_span.ok_or("batch request requires a model span")?;
        meta.model.get_or_insert_with(|| alias.clone());
        meta.batch_models.push(BatchModel { alias, span: (start + span.start, start + span.end), capabilities: inspected.capabilities });
        meta.files.extend(inspected.files);
        meta.state.extend(inspected.state);
        meta.state.extend(inspected.previous);
        meta.untracked_state |= inspected.untracked_state;
        if meta.files.len() + meta.state.len() > 4096 {
            return Err("too many batch state references".into());
        }
    }
    meta.batch_models.sort_by_key(|model| model.span.0);
    meta.files.sort_unstable();
    meta.files.dedup();
    meta.state.sort_unstable();
    meta.state.dedup();
    Ok(meta)
}

fn inspect_body(body: &Bytes, user_fallback: bool, native_state: bool) -> Result<Metadata> {
    let root: Fields<'_> = serde_json::from_slice(body).map_err(|e| format!("invalid JSON: {e}"))?;
    let mut meta = Metadata { model: root.string("model")?, previous: if native_state { root.string("previous_response_id")? } else { None }, ..Default::default() };
    if let Some(raw) = root.get("model") {
        let start = raw.get().as_ptr() as usize - body.as_ptr() as usize;
        meta.model_span = Some(start..start + raw.get().len());
    }
    if let Some(raw) = root.get("metadata").filter(|v| v.get() != "null") {
        let fields: Fields<'_> = serde_json::from_str(raw.get()).map_err(|_| "metadata must be an object with unique keys")?;
        meta.session = fields.string("session_id")?;
        if meta.session.is_none() && user_fallback {
            meta.session = fields.string("user_id")?;
        }
    }
    if meta.session.is_none() && user_fallback {
        meta.session = root.string("user")?;
    }
    if native_state {
        meta.store = root.get("store").is_some_and(|value| value.get() == "true");
        meta.single_completion = root.get("n").is_none_or(|value| matches!(value.get(), "1" | "null"));
        for key in ["conversation", "container", "previous_message_id"] {
            if let Some(raw) = root.get(key).filter(|v| v.get() != "null") {
                if raw.get().starts_with('{') {
                    if let Some(id) = fields(raw)?.string("id")? {
                        meta.state.push(id);
                    }
                } else if let Some(id) = root.string(key)? {
                    meta.state.push(id);
                }
            }
        }
        if root.get("skills").is_some_and(|raw| raw.get() != "null") {
            meta.untracked_state = true;
        }
        if let Some(raw) = root.get("modalities")
            && let Ok(modalities) = array(raw)
            && modalities.iter().any(|item| serde_json::from_str::<String>(item.get()).is_ok_and(|value| value == "audio"))
        {
            meta.requires(Capability::AudioOutput);
        }
        if root.get("functions").and_then(|raw| array(raw).ok()).is_some_and(|functions| !functions.is_empty()) {
            meta.requires(Capability::Tools);
        }
        if ["response_format", "output_format"].iter().any(|key| is_structured(root.get(key)))
            || ["text", "output_config"].iter().any(|key| is_structured(root.get(key).and_then(|raw| fields(raw).ok()).and_then(|options| options.get("format"))))
        {
            meta.requires(Capability::StructuredOutput);
        }
        if let Some(v) = root.get("prompt").filter(|v| v.get().starts_with('{')) {
            let f: Fields<'_> = serde_json::from_str(v.get()).map_err(|e| e.to_string())?;
            if f.get("id").is_some() {
                meta.untracked_state = true;
            }
        }
        for key in ["input", "messages", "items", "images", "mask"] {
            if let Some(v) = root.get(key) {
                walk_content(v, 0, &mut meta)?;
            }
        }
        if let Some(v) = root.get("tools").filter(|v| v.get() != "null") {
            walk_tools(v, &mut meta)?;
        }
    }
    for id in meta.model.iter().chain(meta.session.iter()).chain(meta.previous.iter()).chain(meta.files.iter()).chain(meta.state.iter()) {
        valid_id(id)?;
    }
    meta.files.sort_unstable();
    meta.files.dedup();
    meta.state.sort_unstable();
    meta.state.dedup();
    Ok(meta)
}

fn fields(raw: &RawValue) -> Result<Fields<'_>> {
    serde_json::from_str(raw.get()).map_err(|e| e.to_string())
}
fn array(raw: &RawValue) -> Result<Vec<&RawValue>> {
    array_limit(raw, 65_536)
}

fn array_limit(raw: &RawValue, max_entries: usize) -> Result<Vec<&RawValue>> {
    struct Bounded(usize);
    impl<'de> Visitor<'de> for Bounded {
        type Value = Vec<&'de RawValue>;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            write!(f, "array with at most {} items", self.0)
        }
        fn visit_seq<A: de::SeqAccess<'de>>(self, mut input: A) -> std::result::Result<Self::Value, A::Error> {
            let mut result = Vec::new();
            while let Some(v) = input.next_element::<&'de RawValue>()? {
                if result.len() >= self.0 {
                    return Err(de::Error::custom("too many native array entries"));
                }
                result.push(v);
            }
            Ok(result)
        }
    }
    let mut d = serde_json::Deserializer::from_str(raw.get());
    d.deserialize_seq(Bounded(max_entries)).map_err(|e| e.to_string())
}
fn walk_content(raw: &RawValue, depth: usize, m: &mut Metadata) -> Result<()> {
    if depth > 128 {
        return Err("native content is too deeply nested".into());
    }
    match raw.get().as_bytes().first() {
        Some(b'[') => {
            for item in array(raw)? {
                walk_content(item, depth + 1, m)?;
            }
        }
        Some(b'{') => {
            let f = fields(raw)?;
            let kind = f.get("type").and_then(|v| serde_json::from_str::<String>(v.get()).ok());
            match kind.as_deref() {
                Some("image" | "image_url" | "input_image" | "computer_screenshot") => m.requires(Capability::ImageInput),
                Some("input_audio" | "audio") => m.requires(Capability::AudioInput),
                Some("file" | "input_file" | "document" | "container_upload") => m.requires(Capability::FileInput),
                Some("tool_use" | "tool_result" | "function_call" | "function_call_output" | "custom_tool_call" | "custom_tool_call_output") => m.requires(Capability::Tools),
                _ => {}
            }
            if f.get("tool_calls").is_some_and(|raw| raw.get() != "null") {
                m.requires(Capability::Tools);
            }
            if f.string("role").ok().flatten().as_deref() == Some("assistant")
                && let Some(audio) = f.get("audio").filter(|raw| raw.get().starts_with('{'))
                && let Some(id) = fields(audio)?.string("id")?
            {
                m.state.push(id);
                m.requires(Capability::AudioOutput);
            }
            if (matches!(kind.as_deref(), Some("input_file" | "input_image" | "container_upload" | "computer_screenshot")) || kind.is_none())
                && let Some(id) = f.string("file_id")?
            {
                m.files.push(id);
            }
            if kind.as_deref() == Some("item_reference")
                && let Some(id) = f.string("id")?
            {
                m.state.push(id);
            }
            if let Some(source) = f.get("source").filter(|v| v.get().starts_with('{')) {
                let source = fields(source)?;
                if source.string("type")?.as_deref() == Some("file")
                    && let Some(id) = source.string("file_id")?
                {
                    m.files.push(id);
                }
            }
            if let Some(file) = f.get("file").filter(|v| v.get().starts_with('{'))
                && let Some(id) = fields(file)?.string("file_id")?
            {
                m.files.push(id);
            }
            for key in ["content", "output"] {
                if let Some(child) = f.get(key) {
                    walk_content(child, depth + 1, m)?;
                }
            }
        }
        _ => (),
    }
    if m.files.len() + m.state.len() > 4096 {
        return Err("too many file references".into());
    }
    Ok(())
}
fn walk_tools(raw: &RawValue, m: &mut Metadata) -> Result<()> {
    let tools = array(raw)?;
    if !tools.is_empty() {
        m.requires(Capability::Tools);
    }
    for tool in tools {
        let f = fields(tool)?;
        match f.string("type")?.as_deref() {
            Some("image_generation") => m.requires(Capability::ImageOutput),
            Some("file_search") => {
                if let Some(ids) = f.get("vector_store_ids").filter(|v| v.get() != "null") {
                    read_ids(ids, &mut m.state)?;
                }
            }
            Some("code_interpreter") => {
                if let Some(c) = f.get("container").filter(|v| v.get() != "null") {
                    if c.get().starts_with('"') {
                        let id: String = serde_json::from_str(c.get()).map_err(|_| "container must be a string")?;
                        m.state.push(id);
                    } else if c.get().starts_with('{') {
                        let c = fields(c)?;
                        if let Some(ids) = c.get("file_ids").filter(|v| v.get() != "null") {
                            read_ids(ids, &mut m.files)?;
                        }
                    }
                }
            }
            Some("shell") => {
                if let Some(raw) = f.get("environment").filter(|raw| raw.get().starts_with('{')) {
                    let environment = fields(raw)?;
                    if let Some(id) = environment.string("container_id")? {
                        m.state.push(id);
                    }
                    if let Some(ids) = environment.get("file_ids").filter(|v| v.get() != "null") {
                        read_ids(ids, &mut m.files)?;
                    }
                }
            }
            _ => (),
        }
        if m.files.len() + m.state.len() > 4096 {
            return Err("too many state references".into());
        }
    }
    Ok(())
}

fn read_ids(raw: &RawValue, target: &mut Vec<String>) -> Result<()> {
    for value in array(raw)? {
        if target.len() >= 4096 {
            return Err("too many state references".into());
        }
        let id = serde_json::from_str(value.get()).map_err(|_| "resource IDs must be strings")?;
        target.push(id);
    }
    Ok(())
}

fn is_structured(raw: Option<&RawValue>) -> bool {
    raw.and_then(|raw| fields(raw).ok()).and_then(|format| format.string("type").ok().flatten()).is_some_and(|kind| matches!(kind.as_str(), "json_schema" | "json_object"))
}

#[cfg(test)]
mod tests;
