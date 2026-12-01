//! What apibond knows about the native OpenAI / Anthropic / Responses /
//! Embeddings payloads. Pure: no I/O, no clock.
//!
//! | module | used by | what it is |
//! | --- | --- | --- |
//! | [`inspect`] | gateway | the routing metadata of a JSON request (model, session, state handles) |
//! | [`rewrite`] | worker | the public model replaced by the upstream model, bytes otherwise untouched |
//! | [`probe`] | worker | the incremental observer of a created response's or file's id |
//! | [`headers`] | both | hop-by-hop and credential filtering |

pub mod headers;
pub mod inspect;
pub mod probe;
pub mod rewrite;

pub mod multipart;
