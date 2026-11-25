//! The payload layout every apibond event uses:
//!
//! ```text
//! [head_len u32 LE][head: JSON][headers_len u32 LE][headers block][body: raw bytes to the end]
//! headers block = [count u16 LE] { [name_len u16 LE][name][value_len u32 LE][value] }*
//! ```
//!
//! The body is never re-encoded: decoding hands back a slice of the event's
//! payload. Header values stay bytes (HTTP allows non-UTF-8 values).

use bytes::Bytes;
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::fmt;

/// HTTP header pairs, in order, values as sent.
pub type Headers = Vec<(String, Vec<u8>)>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WireError(pub String);

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "malformed apibond payload: {}", self.0)
    }
}

impl std::error::Error for WireError {}

fn bad(what: &str) -> WireError {
    WireError(what.to_owned())
}

/// Encodes a frame. `head` is JSON-serialised; `body` is appended as is.
pub fn encode<T: Serialize>(head: &T, headers: &Headers, body: &[u8]) -> Vec<u8> {
    let json = serde_json::to_vec(head).expect("apibond heads serialize");
    let block = headers_block(headers);
    let mut out = Vec::with_capacity(8 + json.len() + block.len() + body.len());
    out.extend_from_slice(&u32::try_from(json.len()).expect("small head").to_le_bytes());
    out.extend_from_slice(&json);
    out.extend_from_slice(&u32::try_from(block.len()).expect("small header block").to_le_bytes());
    out.extend_from_slice(&block);
    out.extend_from_slice(body);
    out
}

/// Decodes a frame; the body is a slice of `payload`.
pub fn decode<T: DeserializeOwned>(payload: &Bytes) -> Result<(T, Headers, Bytes), WireError> {
    let mut at = 0usize;
    let head_len = read_u32(payload, &mut at)? as usize;
    let json = take(payload, &mut at, head_len)?;
    let head = serde_json::from_slice(json).map_err(|e| WireError(format!("head: {e}")))?;
    let block_len = read_u32(payload, &mut at)? as usize;
    let block = take(payload, &mut at, block_len)?;
    let headers = parse_headers(block)?;
    Ok((head, headers, payload.slice(at..)))
}

fn headers_block(headers: &Headers) -> Vec<u8> {
    let mut out = Vec::new();
    let count = u16::try_from(headers.len()).expect("at most 65535 headers");
    out.extend_from_slice(&count.to_le_bytes());
    for (name, value) in headers {
        out.extend_from_slice(&u16::try_from(name.len()).expect("short header name").to_le_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&u32::try_from(value.len()).expect("header value fits").to_le_bytes());
        out.extend_from_slice(value);
    }
    out
}

fn parse_headers(block: &[u8]) -> Result<Headers, WireError> {
    if block.is_empty() {
        return Ok(Vec::new());
    }
    let mut at = 0usize;
    let count = read_u16(block, &mut at)?;
    let mut headers = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let name_len = read_u16(block, &mut at)? as usize;
        let name = std::str::from_utf8(take(block, &mut at, name_len)?).map_err(|_| bad("header name is not UTF-8"))?.to_owned();
        let value_len = read_u32(block, &mut at)? as usize;
        let value = take(block, &mut at, value_len)?.to_vec();
        headers.push((name, value));
    }
    if at != block.len() {
        return Err(bad("trailing bytes in the header block"));
    }
    Ok(headers)
}

fn take<'a>(input: &'a [u8], at: &mut usize, len: usize) -> Result<&'a [u8], WireError> {
    let end = at.checked_add(len).filter(|end| *end <= input.len()).ok_or_else(|| bad("truncated"))?;
    let slice = &input[*at..end];
    *at = end;
    Ok(slice)
}

fn read_u32(input: &[u8], at: &mut usize) -> Result<u32, WireError> {
    let bytes = take(input, at, 4)?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn read_u16(input: &[u8], at: &mut usize) -> Result<u16, WireError> {
    let bytes = take(input, at, 2)?;
    Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
}

#[cfg(test)]
mod tests;
