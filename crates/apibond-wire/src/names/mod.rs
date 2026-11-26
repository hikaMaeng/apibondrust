//! Channels and event types. One channel per kind of work, so the event
//! servers can give each its own durability (calls survive a restart,
//! cancels are one-shot dispatch).

/// Claimable: one client request. The worker routes it when it starts it.
pub const CALL_CHANNEL: &str = "apibond.call";
/// A native API request.
pub const CALL: &str = "call";
/// Claimable: the router's state (`GET /status`). Its own channel and
/// window, so it never waits behind calls that hold every call slot. The
/// payload is the request's answer channel (UTF-8), nothing else.
pub const STATUS_CHANNEL: &str = "apibond.status";
pub const STATUS: &str = "status";

/// Claimable: one piece of a large request body (a chunk series).
pub const PART_CHANNEL: &str = "apibond.part";
pub const PART: &str = "part";

/// Dispatch: the client of a request went away. The payload is that
/// request's answer channel (UTF-8): the one name both sides know it by.
pub const CANCEL_CHANNEL: &str = "apibond.cancel";
pub const CANCEL: &str = "cancel";

/// Dispatch: one request's answer, on a channel of its own
/// ([`answer_channel`]). The gateway subscribes it before it registers the
/// request and lets it go once the answer ended or it gave up; the event
/// servers route by this channel alone. Its events are the fragments
/// ([`FRAGMENT`], [`crate::fragment`]) and then the result ([`OUTCOME`],
/// [`crate::outcome`]).
pub const ANSWER_PREFIX: &str = "apibond.answer.";
pub const FRAGMENT: &str = "fragment";
pub const OUTCOME: &str = "outcome";

/// The answer channel of the request named `request` (a UUIDv7 the gateway draws).
pub fn answer_channel(request: &str) -> String {
    format!("{ANSWER_PREFIX}{request}")
}
