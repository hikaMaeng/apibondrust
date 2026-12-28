use crate::auth::{Scope, hex};
use crate::errors::{ApiError, failure};
use apibond_config::{AUTO_MODEL, Config};
use axum::extract::{ConnectInfo, Request};
use axum::http::HeaderName;
use parking_lot::{Mutex, RwLock};
use ring::hmac;
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr};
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
    lan_proof: Option<Scope>,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Change {
    Issue,
    Delete { id: String },
    Update { revision: String, id: String, header: String, disabled_models: BTreeSet<String> },
}

pub(crate) struct Access {
    pub(crate) scope: Scope,
    pub(crate) lan: bool,
    token: Option<Arc<Token>>,
}

impl Access {
    pub(crate) fn token_id(&self) -> Option<[u8; 8]> {
        self.token.as_ref().map(|token| token.digest[..8].try_into().unwrap())
    }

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
        let lan_proof = match path.as_ref().map(|path| fs::read_to_string(path.with_file_name("ingress.key"))) {
            Some(Ok(key)) if key.trim().len() >= 32 => Some(Sha256::digest(key.trim().as_bytes()).into()),
            Some(Ok(_)) => return Err("invalid LAN proxy key".into()),
            Some(Err(err)) if err.kind() != io::ErrorKind::NotFound => return Err(format!("read LAN proxy key: {err}")),
            _ => None,
        };
        Ok(Self { path, settings: RwLock::new(Arc::new(settings)), write: Mutex::new(()), lan_proof })
    }

    pub(crate) fn authenticate(&self, request: &mut Request, fallback: impl FnOnce(&axum::http::HeaderMap) -> Result<Scope, ApiError>) -> Result<Access, ApiError> {
        let via_proxy = request.headers_mut().remove("x-apibond-domain").is_some();
        let lan = lan_client(request, self.lan_proof.as_ref(), via_proxy);
        let direct = !via_proxy && (ip_authority(request) || docker_desktop_request(request));
        let headers = request.headers_mut();
        let settings = self.settings.read().clone();
        let mut token = None;
        let scope = if settings.enabled && (direct || lan) {
            [0; 32]
        } else if settings.enabled {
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
            let id = format!("{:016x}", u64::from_be_bytes(digest[..8].try_into().unwrap()));
            let entry = settings.tokens.get(&id).ok_or_else(invalid_credential)?;
            if entry.digest.ct_eq(&digest).unwrap_u8() != 1 || name != entry.header {
                return Err(invalid_credential());
            }
            token = Some(entry.clone());
            digest
        } else {
            fallback(headers)?
        };
        for name in &settings.headers {
            headers.remove(name.as_str());
        }
        Ok(Access { scope, lan, token })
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
        settings.refresh();
        save(path, &settings).map_err(|err| {
            tracing::warn!(%err, "cannot save token settings");
            failure(503, "cannot save token settings")
        })?;
        let result = json!({"settings": settings.view(config), "issued": issued});
        *self.settings.write() = Arc::new(settings);
        Ok(result)
    }
}

impl Settings {
    fn refresh(&mut self) {
        self.enabled = !self.tokens.is_empty();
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

// Check both Host and the request target (HTTP/2 or absolute form) when present.
fn authorities_match(request: &Request, matches: impl Fn(&axum::http::uri::Authority) -> bool) -> bool {
    use axum::http::uri::Authority;
    let mut hosts = request.headers().get_all("host").iter();
    let target = request.uri().authority();
    match hosts.next() {
        Some(host) => hosts.next().is_none() && host.to_str().ok().and_then(|s| s.parse::<Authority>().ok()).as_ref().is_some_and(&matches) && target.is_none_or(matches),
        None => target.is_some_and(matches),
    }
}

fn ip_authority(request: &Request) -> bool {
    authorities_match(request, |a| {
        let host = a.host();
        !a.as_str().contains('@') && host.strip_prefix('[').and_then(|s| s.strip_suffix(']')).unwrap_or(host).parse::<IpAddr>().is_ok()
    })
}

// Docker Desktop relays over loopback. See dashboard/apps/dashboard/docs/tokens.md#docker-desktop.
fn docker_desktop_request(request: &Request) -> bool {
    request.extensions().get::<ConnectInfo<SocketAddr>>().is_some_and(|peer| peer.0.ip().to_canonical().is_loopback())
        && authorities_match(request, |a| !a.as_str().contains('@') && a.host().eq_ignore_ascii_case("host.docker.internal") && (!a.as_str().contains(':') || a.port_u16().is_some()))
}

// Only the native TCP ingress knows the signing key. NPM replaces both
// headers from the PROXY v2 record before forwarding to the local socket.
fn lan_client(request: &mut Request, proof: Option<&Scope>, via_proxy: bool) -> bool {
    let supplied = request.headers_mut().remove("x-apibond-lan-proof");
    let source = request.headers_mut().remove("x-apibond-peer");
    let Some(peer) = request.extensions().get::<ConnectInfo<SocketAddr>>() else { return false };
    let peer = peer.0.ip().to_canonical();
    let ip = if via_proxy {
        let (Some(secret), Some(signature), Some(source)) = (proof, supplied, source) else { return false };
        let Some(ip) = source.to_str().ok().and_then(|s| s.parse::<IpAddr>().ok()) else { return false };
        let key = hmac::Key::new(hmac::HMAC_SHA256, secret);
        let tag = match ip {
            IpAddr::V4(v4) => hmac::sign(&key, &v4.octets()),
            IpAddr::V6(v6) => hmac::sign(&key, &v6.octets()),
        };
        let trusted = peer.is_loopback() || request.extensions().get::<crate::ingress::ProxyPeer>().is_some();
        if !trusted || hex(tag.as_ref().try_into().unwrap()).as_bytes().ct_eq(signature.as_bytes()).unwrap_u8() != 1 {
            return false;
        }
        ip.to_canonical()
    } else {
        peer
    };
    matches!(ip, IpAddr::V4(ip) if ip.octets()[..2] == [192, 168])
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
    settings.refresh();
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

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;

    #[test]
    fn docker_desktop_requires_loopback_and_matching_authorities() {
        let local = ConnectInfo("127.0.0.1:5000".parse::<SocketAddr>().unwrap());
        let docker = "host.docker.internal:18180";
        let request = |host: &str| Request::builder().extension(local).header("host", host);
        for host in [docker, "HOST.DOCKER.INTERNAL"] {
            assert!(docker_desktop_request(&request(host).body(Body::empty()).unwrap()));
        }
        for host in ["host.docker.internal.example", "user@host.docker.internal", "host.docker.internal:bad", "localhost"] {
            assert!(!docker_desktop_request(&request(host).body(Body::empty()).unwrap()));
        }
        let target = "http://host.docker.internal:18180/v1/models";
        assert!(docker_desktop_request(&Request::builder().extension(local).uri(target).body(Body::empty()).unwrap()));
        for builder in [
            Request::builder().header("host", docker),
            request(docker).header("host", docker),
            request(docker).uri("http://api.example/v1/models"),
            request("api.example").uri(target),
            request(docker).extension(ConnectInfo("172.18.0.2:5000".parse::<SocketAddr>().unwrap())).header("x-forwarded-for", "127.0.0.1"),
        ] {
            assert!(!docker_desktop_request(&builder.body(Body::empty()).unwrap()));
        }
    }

    #[test]
    fn lan_and_ip_ignore_credentials_while_remote_domains_require_them() {
        let mut store = Store::open(None).unwrap();
        store.lan_proof = Some(Sha256::digest(b"test-proof").into());
        let mut settings = Settings::default();
        let token = Token { digest: Sha256::digest(b"valid").into(), header: DEFAULT_HEADER.into(), disabled_models: BTreeSet::new() };
        settings.tokens.insert(hex(&token.digest)[..16].into(), Arc::new(token));
        settings.refresh();
        *store.settings.write() = Arc::new(settings);
        for (addr, proof, allowed) in [
            ("192.168.0.1:40", "", true),
            ("[::ffff:192.168.255.254]:40", "", true),
            ("192.169.1.1:40", "", false),
            ("10.0.0.1:40", "", false),
            ("172.18.0.1:40", "test-proof", false),
            ("127.0.0.1:40", "bad", false),
            ("127.0.0.1:40", "test-proof", false),
        ] {
            let request = || {
                let mut req = Request::builder().header("host", "api.example").header("x-apibond-lan-proof", proof).header("x-forwarded-for", "192.168.1.1").body(Body::empty()).unwrap();
                req.extensions_mut().insert(ConnectInfo(addr.parse::<SocketAddr>().unwrap()));
                req
            };
            let mut req = request();
            assert_eq!(store.authenticate(&mut req, |_| panic!()).is_ok(), allowed);
            assert!(!req.headers().contains_key("x-apibond-lan-proof"));
            let mut req = request();
            req.headers_mut().insert("authorization", "Bearer fake".parse().unwrap());
            assert_eq!(store.authenticate(&mut req, |_| panic!()).is_ok(), allowed);
            let mut req = request();
            req.headers_mut().insert("authorization", "Bearer valid".parse().unwrap());
            assert_eq!(store.authenticate(&mut req, |_| panic!()).ok().unwrap().token_id().is_none(), allowed);
        }
        let key = hmac::Key::new(hmac::HMAC_SHA256, &store.lan_proof.unwrap());
        let signature = hex(hmac::sign(&key, &[192, 168, 0, 20]).as_ref().try_into().unwrap());
        for (ip, allowed) in [("192.168.0.20", true), ("192.168.0.21", false), ("203.0.113.4", false)] {
            let mut req = Request::builder()
                .extension(ConnectInfo("192.168.0.6:45000".parse::<SocketAddr>().unwrap()))
                .extension(crate::ingress::ProxyPeer)
                .header("host", "api.example")
                .header("x-apibond-domain", "1")
                .header("x-apibond-peer", ip)
                .header("x-apibond-lan-proof", &signature)
                .body(Body::empty())
                .unwrap();
            assert_eq!(store.authenticate(&mut req, |_| panic!()).is_ok(), allowed);
            assert!(!req.headers().contains_key("x-apibond-lan-proof"));
        }
        for (peer, ip, allowed) in [("127.0.0.1:40", "192.168.0.20", true), ("127.0.0.1:40", "192.168.0.21", false), ("10.0.0.1:40", "192.168.0.20", false)] {
            let mut req = Request::builder()
                .header("host", "api.example")
                .header("x-apibond-domain", "1")
                .header("x-apibond-peer", ip)
                .header("x-apibond-lan-proof", &signature)
                .header("authorization", "Bearer fake")
                .body(Body::empty())
                .unwrap();
            req.extensions_mut().insert(ConnectInfo(peer.parse::<SocketAddr>().unwrap()));
            assert_eq!(store.authenticate(&mut req, |_| panic!()).is_ok(), allowed);
            assert!(!req.headers().contains_key("x-apibond-peer"));
        }
        for host in ["192.168.0.6:18180", "10.1.2.3", "[::1]:18180", "[2001:db8::1]"] {
            let mut req = Request::builder().header("host", host).header("authorization", "Bearer fake").body(Body::empty()).unwrap();
            assert!(store.authenticate(&mut req, |_| panic!()).is_ok());
            req.headers_mut().insert("x-apibond-domain", "1".parse().unwrap());
            assert!(store.authenticate(&mut req, |_| panic!()).is_err());
        }
        for host in ["192.168.0.1.example", "foo@10.0.0.1", "localhost"] {
            let req = Request::builder().header("host", host).body(Body::empty()).unwrap();
            assert!(!ip_authority(&req));
        }
    }
}
