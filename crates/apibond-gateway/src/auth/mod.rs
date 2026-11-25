//! Inbound authentication (the original `App::authenticate`).
//!
//! The scope of a request is the SHA-256 of its credential (all zeros
//! without inbound auth). Sessions and state ownership are kept per scope by
//! the worker, so one client can never reach another's state.

use crate::errors::ApiError;
use apibond_config::{Config, Env, InboundAuth, Result, secret};
use axum::http::HeaderMap;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

pub type Scope = [u8; 32];

pub struct Keys(Vec<Scope>);

impl Keys {
    pub fn load(config: &Config, env: &dyn Env) -> Result<Keys> {
        let mut keys = Vec::new();
        if let InboundAuth::Keys { key_envs } = &config.inbound_auth {
            for name in key_envs {
                keys.push(Sha256::digest(secret(env, name)?.as_bytes()).into());
            }
        }
        Ok(Keys(keys))
    }

    pub fn authenticate(&self, headers: &HeaderMap) -> std::result::Result<Scope, ApiError> {
        let auth = headers.get_all("authorization").iter().collect::<Vec<_>>();
        let api = headers.get_all("x-api-key").iter().collect::<Vec<_>>();
        if auth.len() + api.len() > 1 {
            return Err(ApiError::new(401, "supply only one inbound credential"));
        }
        if self.0.is_empty() {
            return Ok([0; 32]);
        }
        let credential = if let Some(v) = auth.first() {
            v.to_str().ok().and_then(|s| s.split_once(' ').filter(|(scheme, _)| scheme.eq_ignore_ascii_case("Bearer")).map(|(_, credential)| credential))
        } else {
            api.first().and_then(|v| v.to_str().ok())
        };
        let candidate: Scope = Sha256::digest(credential.unwrap_or("").as_bytes()).into();
        let mut matched = 0u8;
        for key in &self.0 {
            matched |= key.ct_eq(&candidate).unwrap_u8();
        }
        if matched == 1 && credential.is_some() { Ok(candidate) } else { Err(ApiError::new(401, "invalid or missing APIBond credential")) }
    }
}

pub fn hex(scope: &Scope) -> String {
    scope.iter().map(|b| format!("{b:02x}")).collect()
}
