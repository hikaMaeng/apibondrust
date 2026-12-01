//! Reads the routing model without touching multipart file bytes.

use apibond_config::{Result, valid_id};
use memchr::memmem;
use std::ops::Range;

pub fn boundary(value: &str) -> Option<String> {
    let content_type: mime::Mime = value.parse().ok()?;
    if content_type.type_() != mime::MULTIPART || content_type.subtype() != mime::FORM_DATA {
        return None;
    }
    let value = content_type.get_param(mime::BOUNDARY)?.as_str();
    (value.len() <= 70 && value.is_ascii() && !value.is_empty()).then(|| value.to_owned())
}

pub fn model<'a>(body: &'a [u8], boundary: &str) -> Result<Option<(&'a str, Range<usize>)>> {
    let delimiter = format!("--{boundary}");
    let marker = format!("\r\n{delimiter}");
    let find = memmem::Finder::new(marker.as_bytes());
    let mut start = if body.starts_with(delimiter.as_bytes()) { 0 } else { find.find(body).ok_or("missing multipart boundary")? + 2 };
    let mut model = None;
    loop {
        start += delimiter.len();
        if body[start..].starts_with(b"--") {
            return Ok(model);
        }
        let bytes = body[start..].strip_prefix(b"\r\n").ok_or("invalid multipart boundary")?;
        start += 2;
        let header_end = memmem::find(&bytes[..bytes.len().min(16_384)], b"\r\n\r\n").ok_or("invalid multipart part headers")?;
        let headers = std::str::from_utf8(&bytes[..header_end]).map_err(|_| "invalid multipart part headers")?;
        let value_start = start + header_end + 4;
        let index = find
            .find_iter(&body[value_start..])
            .map(|n| value_start + n)
            .find(|&i| {
                let after = &body[i + marker.len()..];
                after.starts_with(b"\r\n") || after.starts_with(b"--")
            })
            .ok_or("missing multipart part boundary")?;
        for header in headers.split("\r\n") {
            let Some((name, value)) = header.split_once(':') else { continue };
            if !name.eq_ignore_ascii_case("content-disposition") {
                continue;
            }
            let Ok(disposition) = format!("application/{}", value.trim()).parse::<mime::Mime>() else { continue };
            if disposition.subtype() != mime::FORM_DATA || disposition.get_param("name").is_none_or(|name| name.as_str() != "model") {
                continue;
            }
            if model.is_some() {
                return Err("duplicate multipart model".into());
            }
            let range = value_start..index;
            let value = std::str::from_utf8(&body[range.clone()]).map_err(|_| "invalid multipart model")?;
            valid_id(value)?;
            model = Some((value, range));
        }
        start = index + 2;
    }
}
