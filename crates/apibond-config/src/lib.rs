//! The apibond configuration: one JSON file read by both programs.
//!
//! | section | read by |
//! | --- | --- |
//! | `listen`, `inbound_auth`, `limits` | gateway |
//! | `backends`, `routing`, `transport` | worker |
//! | `models` | both (the gateway checks aliases and raw mode; the worker binds them to backends) |
//! | `runtime` | both (their own tokio runtime) |
//! | `events` | both (event servers, token, the event-size knobs) |
//!
//! Secrets are never in the file: it names environment variables. Reading
//! them goes through an [`Env`] so tests need not touch the process
//! environment.

mod schema;
mod secret;
mod validate;

pub use apibond_wire::Api;
pub use schema::*;
pub use secret::{Env, ProcessEnv, secret};
pub use validate::{reserved_header, valid_id};

pub type Result<T> = std::result::Result<T, String>;

impl Config {
    /// Reads, parses and validates against the process environment.
    pub fn load(path: &std::path::Path) -> Result<Self> {
        let bytes = std::fs::read(path).map_err(|e| format!("read config: {e}"))?;
        let config: Self = serde_json::from_slice(&bytes).map_err(|e| format!("invalid config: {e}"))?;
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<()> {
        self.validate_with(&ProcessEnv)
    }
}

#[cfg(test)]
mod tests;
