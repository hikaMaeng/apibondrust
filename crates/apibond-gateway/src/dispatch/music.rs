//! ACE Music serves one resident model and addresses songs by session ID.
use crate::errors::{ApiError, failure};
use apibond_native::inspect::{Fields, Metadata};
use axum::extract::{ConnectInfo, Request};
use bytes::Bytes;
use std::net::SocketAddr;

pub(super) fn upstream(request: &Request) -> Result<String, ApiError> {
    if !request.extensions().get::<ConnectInfo<SocketAddr>>().is_some_and(|peer| peer.0.ip().is_loopback()) {
        return Err(failure(403, "music generation is local only"));
    }
    let mut params = form_urlencoded::parse(request.uri().query().unwrap_or_default().as_bytes());
    let rest = request.uri().path().strip_prefix("/v1/music/generations").unwrap();
    let (id, operation) = rest.trim_start_matches('/').split_once('/').unwrap_or((rest.trim_start_matches('/'), ""));
    let mut url = String::from("/v1/sessions");
    if !id.is_empty() {
        url.push('/');
        url.push_str(id);
    }
    let invalid = || failure(400, "invalid music query parameters");
    match operation {
        "" => {}
        "cancel" => url.push_str("/stop"),
        "content" => url.push_str(match params.next().as_ref().map(|(k, v)| (k.as_ref(), v.as_ref())) {
            None | Some(("format", "flac")) => "/flac",
            Some(("format", "wav")) => "/wav",
            Some(("format", "mp3")) => "/mp3",
            _ => return Err(invalid()),
        }),
        "events" | "stream" => {
            let mut values = std::collections::BTreeMap::new();
            for (name, value) in params.by_ref() {
                if values.insert(name, value.parse::<u64>().map_err(|_| invalid())?).is_some() {
                    return Err(invalid());
                }
            }
            if operation == "events" {
                let since = values.remove("since").unwrap_or(0);
                url.push_str(&format!("/events?since={since}"));
            } else {
                let start = values.remove("start").ok_or_else(invalid)?;
                let end = values.remove("end").ok_or_else(invalid)?;
                if end <= start || end - start > 32 * 48000 {
                    return Err(invalid());
                }
                url.push_str(&format!("/pcm?start={start}&end={end}"));
            }
            if !values.is_empty() {
                return Err(invalid());
            }
        }
        _ => return Err(failure(404, "unknown music operation")),
    }
    if params.next().is_some() {
        return Err(invalid());
    }
    Ok(url)
}

pub(super) fn create(data: Bytes) -> (Result<Metadata, String>, Bytes) {
    let translate = || -> Result<_, String> {
        let fields: Fields<'_> = serde_json::from_slice(&data).map_err(|e| format!("invalid music JSON: {e}"))?;
        let model = fields.string("model")?;
        let mut options = std::collections::BTreeMap::new();
        for (key, raw) in &fields.0 {
            let name = match key.as_str() {
                "model" => continue,
                "prompt" => "caption",
                "batch" if raw.get() != "1" => return Err("submit one music job per request".into()),
                other => other,
            };
            if options.insert(name, *raw).is_some() {
                return Err("supply either prompt or caption".into());
            }
        }
        if fields.string("caption")?.or(fields.string("prompt")?).is_none_or(|s| s.trim().is_empty()) {
            return Err("music generation requires a prompt or caption".into());
        }
        let body = serde_json::to_vec(&options).map_err(|e| e.to_string())?;
        Ok((Metadata { model, ..Metadata::default() }, Bytes::from(body)))
    };
    match translate() {
        Ok((meta, body)) => (Ok(meta), body),
        Err(error) => (Err(error), data),
    }
}
