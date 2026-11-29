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
pub mod names;
pub mod outcome;
pub mod part;
pub mod reload;

pub use api::Api;
pub use call::{BodyRef, CallHead};
pub use fragment::Fragment;
pub use frame::{Headers, WireError};
pub use outcome::{Outcome, ResponseHead};
pub use part::PartHead;
