//! Fixtures for apibond's tests and harness.
//!
//! | module | what it is |
//! | --- | --- |
//! | [`serve`] | an `axum` router on a loopback port, stopped on drop |
//! | [`mock`] | the original contract tests' fake inference server |
//! | [`embed`] | the original embeddings tests' fake server |
//! | [`bench`] | the original benchmark's fake upstream (reads and discards bodies) |
//! | [`stack`] | event engine(s), worker and gateway in this process, wired like the real programs |

pub mod bench;
pub mod embed;
pub mod mock;
pub mod serve;
pub mod stack;
