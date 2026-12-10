//! Event types. A channel has no name: every request is a stream of its own,
//! a UUIDv7 the gateway draws (`ruvent_contract::Channel::new()`). The request waits
//! on it, the worker answers on it, the gateway cancels on it. The event
//! servers route claimable work to the worker by type and dispatch by
//! channel; their settings and grants are by type too (ruvent plan 9.14).
//!
//! | range | kind | types |
//! | --- | --- | --- |
//! | 1–99 | claimable: work for the worker | [`CALL`], [`STATUS`], [`PART`] |
//! | 100–199 | dispatch: what goes back on a request's channel | [`CANCEL`], [`FRAGMENT`], [`OUTCOME`] |

/// Claimable: one client request, on the request's channel. The worker
/// routes it when it starts it and answers on the same channel.
pub const CALL: u16 = 1;
/// Claimable: the router's state (`GET /status`), on the ask's own channel.
/// Its own type and the worker's own service, so it never waits behind calls
/// that hold every call slot. The payload is empty.
pub const STATUS: u16 = 2;
/// Claimable: one piece of a large request body (a chunk series), on the
/// series' own channel.
pub const PART: u16 = 3;
/// Claimable: signed management request to reload the worker's configuration.
pub const RELOAD: u16 = 4;
/// Claimable: speech status and cancellation, admitted while synthesis is busy.
pub const SPEECH_CONTROL: u16 = 5;

/// Dispatch: the client of a request went away. Sent on the request's
/// channel; the payload is empty.
pub const CANCEL: u16 = 100;
/// Dispatch: one fragment of a request's answer ([`crate::fragment`]).
pub const FRAGMENT: u16 = 101;
/// Dispatch: a request's result ([`crate::outcome`]): the last event of its answer.
pub const OUTCOME: u16 = 102;
