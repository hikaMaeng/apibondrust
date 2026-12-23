//! What the apibond gateway and worker say to each other through the event
//! servers. Pure: encoding and decoding only.
//!
//! | module | what it is |
//! | --- | --- |
//! | [`names`] | channels and event types |
//! | [`api`] | the native API families |
//! | [`frame`] | the one payload layout: JSON head, header block, raw body |
//! | [`call`] | a client request turned into a claimable event |
//! | [`fragment`] | a streamed piece of the answer (dispatch, on the request's channel) |
//! | [`outcome`] | the terminal result (dispatch, on the request's channel, with the completion) |
//! | [`part`] | one piece of a large request body (claimable chunk series) |

pub mod api;
pub mod call;
pub mod fragment;
pub mod frame;
pub mod modu;
pub mod names;
pub mod outcome;
pub mod part;
pub mod reload;

pub use api::{Api, Capability};
pub use call::{BatchModel, BodyRef, CallHead};
pub use fragment::Fragment;
pub use frame::{Headers, WireError};
pub use outcome::{Outcome, ResponseHead};
pub use part::PartHead;

const ANSWER_RUN_PREFIX: &[u8; 4] = b"ABR1";

/// Distinguishes overlapping attempts on the same request channel.
pub fn answer_packet(run: [u8; 16], payload: Vec<u8>) -> Vec<u8> {
    if run == [0; 16] {
        return payload;
    }
    let mut packet = answer_header(run, payload.len());
    packet.extend_from_slice(&payload);
    packet
}

fn answer_header(run: [u8; 16], payload_len: usize) -> Vec<u8> {
    if run == [0; 16] {
        return Vec::with_capacity(payload_len);
    }
    let mut packet = Vec::with_capacity(20 + payload_len);
    packet.extend_from_slice(ANSWER_RUN_PREFIX);
    packet.extend_from_slice(&run);
    packet
}

pub fn answer_run(packet: &bytes::Bytes) -> Result<([u8; 16], bytes::Bytes), WireError> {
    if !packet.starts_with(ANSWER_RUN_PREFIX) {
        return Ok(([0; 16], packet.clone()));
    }
    let run = packet.get(4..20).ok_or_else(|| WireError("short answer run".into()))?.try_into().expect("run ID length");
    Ok((run, packet.slice(20..)))
}
