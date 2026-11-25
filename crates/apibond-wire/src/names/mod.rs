//! Channels and event types. One channel per kind of work, so the event
//! servers can give each its own durability (calls survive a restart,
//! cancels are one-shot dispatch).

/// Claimable: one client request. The worker routes it when it starts it.
pub const CALL_CHANNEL: &str = "apibond.call";
/// A native API request.
pub const CALL: &str = "call";
/// Claimable: the router's state (`GET /status`). Its own channel and
/// window, so it never waits behind calls that hold every call slot.
pub const STATUS_CHANNEL: &str = "apibond.status";
pub const STATUS: &str = "status";

/// Claimable: one piece of a large request body (a chunk series).
pub const PART_CHANNEL: &str = "apibond.part";
pub const PART: &str = "part";

/// Dispatch: the client of a request went away; its `correlation` names it.
pub const CANCEL_CHANNEL: &str = "apibond.cancel";
pub const CANCEL: &str = "cancel";
