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

pub use apibond_wire::{Api, Capability};
pub use schema::*;
pub use secret::{Env, ProcessEnv, secret};
pub use validate::{reserved_header, valid_id};

pub type Result<T> = std::result::Result<T, String>;

pub struct AdminConfig {
    pub path: std::path::PathBuf,
    pub key: apibond_wire::reload::ReloadKey,
}

impl AdminConfig {
    pub fn from_env(path: std::path::PathBuf, env: &dyn Env) -> Result<Option<Self>> {
        env.get("APIBOND_ADMIN_TOKEN").map(|token| Ok(Self { path, key: apibond_wire::reload::ReloadKey::new(&token)? })).transpose()
    }
}

#[derive(PartialEq, Eq)]
pub struct PublicModel<'a> {
    pub apis: Vec<Api>,
    pub raw_upstream_model: Option<&'a str>,
}

impl Config {
    /// Reads, parses and validates against the process environment.
    pub fn load(path: &std::path::Path) -> Result<Self> {
        let bytes = std::fs::read(path).map_err(|e| format!("read config: {e}"))?;
        Self::parse(&bytes, &ProcessEnv)
    }

    pub fn parse(bytes: &[u8], env: &dyn Env) -> Result<Self> {
        let config: Self = serde_json::from_slice(bytes).map_err(|e| format!("invalid config: {e}"))?;
        config.validate_with(env)?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<()> {
        self.validate_with(&ProcessEnv)
    }

    pub fn auto_lm_studio(&self) -> Option<&LmStudio> {
        let auto = self.routing.auto.as_ref()?;
        auto.lm_studio.as_ref().or(self.decisions.as_ref())
    }

    /// The model metadata served by the gateway from its startup settings.
    pub fn public_models(&self) -> std::collections::BTreeMap<&str, PublicModel<'_>> {
        let mut models: std::collections::BTreeMap<_, _> = self
            .models
            .iter()
            .map(|(alias, model)| {
                let mut apis: Vec<_> = model.backends.iter().flat_map(|binding| self.backends[&binding.backend].apis.iter().copied()).collect();
                apis.sort_unstable();
                apis.dedup();
                let raw_upstream_model = model.allow_raw.then(|| model.backends[0].model.as_str());
                (alias.as_str(), PublicModel { apis, raw_upstream_model })
            })
            .collect();
        if self.routing.auto.is_some() {
            models.insert(AUTO_MODEL, PublicModel { apis: vec![Api::Openai], raw_upstream_model: None });
        }
        models
    }
}

#[cfg(test)]
mod tests;
