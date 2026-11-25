//! Environment variables that hold secrets, read through a lookup.

use crate::Result;
use std::collections::HashMap;

/// Where secret values come from.
pub trait Env: Send + Sync {
    fn get(&self, name: &str) -> Option<String>;
}

/// The process environment.
pub struct ProcessEnv;

impl Env for ProcessEnv {
    fn get(&self, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }
}

/// A fixed map (tests, embedding).
impl Env for HashMap<String, String> {
    fn get(&self, name: &str) -> Option<String> {
        HashMap::get(self, name).cloned()
    }
}

/// The non-empty value of `name`.
pub fn secret(env: &dyn Env, name: &str) -> Result<String> {
    env.get(name).filter(|s| !s.is_empty()).ok_or_else(|| format!("required environment variable {name} is not set"))
}
