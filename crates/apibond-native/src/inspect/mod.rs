//! The routing metadata of a JSON request, read without re-encoding it:
//! duplicate keys are rejected, unknown fields stay opaque, and nothing but
//! the native content fields is walked.

use apibond_config::{Result, valid_id};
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
}

pub fn inspect(body: &Bytes, user_fallback: bool) -> Result<Metadata> {
    inspect_body(body, user_fallback, true)
}

pub fn inspect_embeddings(body: &Bytes, user_fallback: bool) -> Result<Metadata> {
    inspect_body(body, user_fallback, false)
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
        for key in ["conversation", "container", "skills"] {
            if root.get(key).is_some_and(|v| v.get() != "null") {
                meta.untracked_state = true;
            }
        }
        if let Some(v) = root.get("prompt").filter(|v| v.get().starts_with('{')) {
            let f: Fields<'_> = serde_json::from_str(v.get()).map_err(|e| e.to_string())?;
            if f.get("id").is_some() {
                meta.untracked_state = true;
            }
        }
        for key in ["input", "messages"] {
            if let Some(v) = root.get(key) {
                walk_content(v, 0, &mut meta)?;
            }
        }
        if let Some(v) = root.get("tools").filter(|v| v.get() != "null") {
            walk_tools(v, &mut meta)?;
        }
    }
    for id in meta.model.iter().chain(meta.session.iter()).chain(meta.previous.iter()).chain(meta.files.iter()) {
        valid_id(id)?;
    }
    meta.files.sort_unstable();
    meta.files.dedup();
    Ok(meta)
}

fn fields(raw: &RawValue) -> Result<Fields<'_>> {
    serde_json::from_str(raw.get()).map_err(|e| e.to_string())
}
fn array(raw: &RawValue) -> Result<Vec<&RawValue>> {
    struct Bounded;
    impl<'de> Visitor<'de> for Bounded {
        type Value = Vec<&'de RawValue>;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("array with at most 65536 items")
        }
        fn visit_seq<A: de::SeqAccess<'de>>(self, mut input: A) -> std::result::Result<Self::Value, A::Error> {
            let mut result = Vec::new();
            while let Some(v) = input.next_element::<&'de RawValue>()? {
                if result.len() >= 65536 {
                    return Err(de::Error::custom("too many native array entries"));
                }
                result.push(v);
            }
            Ok(result)
        }
    }
    let mut d = serde_json::Deserializer::from_str(raw.get());
    d.deserialize_seq(Bounded).map_err(|e| e.to_string())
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
            if matches!(kind.as_deref(), Some("input_file" | "input_image" | "container_upload"))
                && let Some(id) = f.string("file_id")?
            {
                m.files.push(id);
            }
            if kind.as_deref() == Some("item_reference") {
                m.untracked_state = true;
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
    if m.files.len() > 4096 {
        return Err("too many file references".into());
    }
    Ok(())
}
fn walk_tools(raw: &RawValue, m: &mut Metadata) -> Result<()> {
    let tools = array(raw)?;
    for tool in tools {
        let f = fields(tool)?;
        match f.string("type")?.as_deref() {
            Some("file_search") => {
                if f.get("vector_store_ids").is_some() {
                    m.untracked_state = true;
                }
            }
            Some("code_interpreter") => {
                if let Some(c) = f.get("container").filter(|v| v.get() != "null") {
                    if c.get().starts_with('"') {
                        m.untracked_state = true;
                    } else if c.get().starts_with('{') {
                        let c = fields(c)?;
                        if let Some(ids) = c.get("file_ids").filter(|v| v.get() != "null") {
                            for id in array(ids)? {
                                if m.files.len() >= 4096 {
                                    return Err("too many file references".into());
                                }
                                let id: String = serde_json::from_str(id.get()).map_err(|_| "file_ids must be strings")?;
                                valid_id(&id)?;
                                m.files.push(id);
                            }
                        }
                    }
                }
            }
            _ => (),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
