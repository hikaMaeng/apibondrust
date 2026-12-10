use crate::auth::{Scope, hex};
use crate::errors::{ApiError, failure};
use apibond_config::{AUTO_MODEL, Config};
use axum::http::{HeaderMap, HeaderName};
use parking_lot::{Mutex, RwLock};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use subtle::ConstantTimeEq;

const DEFAULT_HEADER: &str = "authorization";
const TOKEN_PREFIX: &str = "bond_";
const MAX_BYTES: usize = 1024 * 1024;
const MAX_TOKENS: usize = 256;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Token {
    digest: Scope,
    header: String,
    disabled_models: BTreeSet<String>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    enabled: bool,
    tokens: BTreeMap<String, Arc<Token>>,
    #[serde(skip)]
    headers: BTreeSet<String>,
}

pub(crate) struct Store {
    path: Option<PathBuf>,
    settings: RwLock<Arc<Settings>>,
    write: Mutex<()>,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Change {
    Issue,
    Delete { id: String },
    SetEnabled { enabled: bool },
    Update { revision: String, id: String, header: String, disabled_models: BTreeSet<String> },
}

pub(crate) struct Access {
    pub(crate) scope: Scope,
    token: Option<Arc<Token>>,
}

impl Access {
    pub(crate) fn allows(&self, model: &str, config: &Config) -> bool {
        self.token.as_ref().is_none_or(|token| {
            !token.disabled_models.contains(model)
                && (model != AUTO_MODEL
                    || config.routing.auto.as_ref().is_none_or(|auto| !token.disabled_models.contains(&auto.baseline_model) && !token.disabled_models.contains(&auto.economy_model)))
        })
    }

    pub(crate) fn restricted(&self, config: &Config) -> bool {
        self.token.as_ref().is_some_and(|token| !token.disabled_models.is_empty() && model_ids(config).iter().any(|model| token.disabled_models.contains(*model)))
    }

    pub(crate) fn require(&self, model: &str, config: &Config) -> Result<(), ApiError> {
        if self.allows(model, config) { Ok(()) } else { Err(failure(403, "this token cannot access the requested model")) }
    }
}

impl Store {
    pub(crate) fn open(config: Option<&Path>) -> Result<Self, String> {
        let path = config.map(|config| config.with_file_name(".apibond").join("tokens.json"));
        let settings = match path.as_ref().map(|path| File::open(path).map(|file| (file, path))) {
            Some(Ok((file, path))) => read(file).map_err(|err| format!("read token settings at {}: {err}", path.display()))?,
            Some(Err(err)) if err.kind() != io::ErrorKind::NotFound => return Err(format!("open token settings: {err}")),
            _ => Settings::default(),
        };
        Ok(Self { path, settings: RwLock::new(Arc::new(settings)), write: Mutex::new(()) })
    }

    pub(crate) fn authenticate(&self, headers: &mut HeaderMap, fallback: impl FnOnce(&HeaderMap) -> Result<Scope, ApiError>) -> Result<Access, ApiError> {
        let settings = self.settings.read().clone();
        let mut token = None;
        let scope = if settings.enabled {
            let mut credential = None;
            for name in settings.headers.iter().map(String::as_str) {
                let mut values = headers.get_all(name).iter();
                if let Some(value) = values.next() {
                    if credential.is_some() || values.next().is_some() {
                        return Err(failure(401, "supply only one inbound credential"));
                    }
                    credential = Some((name, value.to_str().ok().and_then(|value| credential_value(name, value))));
                }
            }
            let (name, value) = credential.and_then(|(name, value)| value.map(|v| (name, v))).ok_or_else(invalid_credential)?;
            let digest: Scope = Sha256::digest(value.as_bytes()).into();
            for entry in settings.tokens.values() {
                if entry.digest.ct_eq(&digest).unwrap_u8() == 1 && name == entry.header {
                    token = Some(entry.clone());
                }
            }
            if token.is_none() {
                return Err(invalid_credential());
            }
            digest
        } else {
            fallback(headers)?
        };
        for name in &settings.headers {
            headers.remove(name.as_str());
        }
        Ok(Access { scope, token })
    }

    pub(crate) fn view(&self, config: &Config) -> Value {
        let settings = self.settings.read().clone();
        settings.view(config)
    }

    pub(crate) fn change(&self, change: Change, config: &Config) -> Result<Value, ApiError> {
        let path = self.path.as_ref().ok_or_else(|| failure(503, "token storage is unavailable"))?;
        let _guard = self.write.lock();
        let mut settings = (**self.settings.read()).clone();
        let mut issued = None;
        match change {
            Change::SetEnabled { enabled } => settings.enabled = enabled,
            Change::Issue => {
                if settings.tokens.len() >= MAX_TOKENS {
                    return Err(failure(409, "token limit reached"));
                }
                let (id, secret, digest) = loop {
                    let mut random = [0u8; 32];
                    SystemRandom::new().fill(&mut random).map_err(|_| failure(500, "cannot generate token"))?;
                    let secret = format!("{TOKEN_PREFIX}{}", hex(&random));
                    let digest = Sha256::digest(secret.as_bytes()).into();
                    let id = hex(&digest)[..16].to_owned();
                    if !settings.tokens.contains_key(&id) {
                        break (id, secret, digest);
                    }
                };
                let entry = Token { digest, header: DEFAULT_HEADER.into(), disabled_models: BTreeSet::new() };
                settings.tokens.insert(id.clone(), Arc::new(entry));
                issued = Some(json!({"id": id, "secret": secret}));
            }
            Change::Delete { id } => {
                settings.tokens.remove(&id).ok_or_else(unknown_token)?;
            }
            Change::Update { revision, id, header, disabled_models } => {
                if revision != settings.revision() {
                    return Err(failure(409, "token settings changed"));
                }
                let entry = settings.tokens.get_mut(&id).ok_or_else(unknown_token)?;
                let header = normalize_header(&header).ok_or_else(|| failure(400, "invalid token header"))?;
                let models = model_ids(config);
                if disabled_models.iter().any(|model| !models.contains(model.as_str()) && !entry.disabled_models.contains(model)) {
                    return Err(failure(400, "unknown model in token settings"));
                }
                *entry = Arc::new(Token { digest: entry.digest, header, disabled_models });
            }
        }
        save(path, &settings).map_err(|err| {
            tracing::warn!(%err, "cannot save token settings");
            failure(503, "cannot save token settings")
        })?;
        settings.update_headers();
        let result = json!({"settings": settings.view(config), "issued": issued});
        *self.settings.write() = Arc::new(settings);
        Ok(result)
    }
}

impl Settings {
    fn update_headers(&mut self) {
        self.headers = self.tokens.values().map(|token| token.header.clone()).collect();
    }

    fn revision(&self) -> String {
        hex(&Sha256::digest(serde_json::to_vec(self).expect("serializable token settings")).into())
    }

    fn view(&self, config: &Config) -> Value {
        let tokens = self.tokens.iter().map(|(id, token)| json!({"id": id, "header": token.header, "disabled_models": token.disabled_models})).collect::<Vec<_>>();
        let auto_models = config.routing.auto.as_ref().map(|auto| [&auto.baseline_model, &auto.economy_model]);
        json!({"enabled": self.enabled, "revision": self.revision(), "tokens": tokens, "models": model_ids(config), "auto_models": auto_models})
    }
}

fn model_ids(config: &Config) -> BTreeSet<&str> {
    config.models.keys().map(String::as_str).chain(config.routing.auto.as_ref().map(|_| AUTO_MODEL)).chain(config.decisions.as_ref().map(|lm| lm.model.as_str())).collect()
}

fn normalize_header(name: &str) -> Option<String> {
    if name.len() > 128 {
        return None;
    }
    let header = HeaderName::from_bytes(name.as_bytes()).ok()?;
    let name = header.as_str();
    if !matches!(name, DEFAULT_HEADER | "x-api-key" | "api-key")
        && (apibond_config::reserved_header(name)
            || name.starts_with("content-")
            || name.starts_with("accept")
            || name.starts_with("anthropic-")
            || matches!(name, "cookie" | "origin" | "referer" | "user-agent" | "x-session-id" | "x-claude-code-session-id" | "x-codex-session-id"))
    {
        return None;
    }
    Some(name.to_owned())
}

fn credential_value<'a>(name: &str, value: &'a str) -> Option<&'a str> {
    if name == DEFAULT_HEADER {
        let (scheme, token) = value.split_once(' ')?;
        return scheme.eq_ignore_ascii_case("Bearer").then_some(token);
    }
    Some(value)
}

pub(crate) fn is_managed_secret(value: &str) -> bool {
    let token = credential_value(DEFAULT_HEADER, value).unwrap_or(value);
    token.strip_prefix(TOKEN_PREFIX).is_some_and(|hex| hex.len() == 64 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

fn invalid_credential() -> ApiError {
    failure(401, "invalid or missing APIBond credential")
}

fn unknown_token() -> ApiError {
    failure(404, "unknown token")
}

fn read(file: File) -> io::Result<Settings> {
    let mut bytes = Vec::new();
    file.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > MAX_BYTES {
        return Err(io::Error::other("token settings exceed byte limit"));
    }
    let mut settings: Settings = serde_json::from_slice(&bytes).map_err(|_| io::Error::other("invalid token settings JSON"))?;
    if settings.tokens.len() > MAX_TOKENS
        || settings.tokens.iter().any(|(id, token)| {
            let Token { digest, header, disabled_models } = token.as_ref();
            id != &hex(digest)[..16] || normalize_header(header).as_ref() != Some(header) || disabled_models.iter().any(|model| apibond_config::valid_id(model).is_err())
        })
    {
        return Err(io::Error::other("invalid token settings"));
    }
    settings.update_headers();
    Ok(settings)
}

fn save(path: &Path, settings: &Settings) -> io::Result<()> {
    let bytes = serde_json::to_vec_pretty(settings)?;
    if bytes.len() > MAX_BYTES {
        return Err(io::Error::other("token settings exceed byte limit"));
    }
    let parent = path.parent().expect("token settings have a parent");
    fs::create_dir_all(parent)?;
    let mut random = [0u8; 32];
    SystemRandom::new().fill(&mut random).map_err(|_| io::Error::other("cannot generate temporary filename"))?;
    let temp = parent.join(format!("tokens-{}.tmp", hex(&random)));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temp)?;
    let written = file.write_all(&bytes).and_then(|_| file.sync_all());
    drop(file);
    let result = written.and_then(|_| fs::rename(&temp, path));
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}
