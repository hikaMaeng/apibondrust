//! The schema and its defaults. Every value is a field with its default.

use apibond_wire::Api;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, net::SocketAddr};

#[derive(Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub schema_version: u32,
    pub listen: SocketAddr,
    pub inbound_auth: InboundAuth,
    #[serde(default)]
    pub runtime: Runtime,
    #[serde(default)]
    pub routing: Routing,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decisions: Option<LmStudio>,
    #[serde(default)]
    pub limits: Limits,
    #[serde(default)]
    pub transport: Transport,
    #[serde(default)]
    pub events: Events,
    #[serde(deserialize_with = "unique_map")]
    pub backends: BTreeMap<String, BackendConfig>,
    #[serde(deserialize_with = "unique_map")]
    pub models: BTreeMap<String, ModelConfig>,
}

#[derive(Clone, PartialEq, Deserialize, Serialize)]
#[serde(tag = "mode", rename_all = "lowercase", deny_unknown_fields)]
pub enum InboundAuth {
    None,
    Keys { key_envs: Vec<String> },
}

#[derive(Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Runtime {
    pub worker_threads: Option<usize>,
    /// Dedicated HTTP listener for the reverse proxy. Keep the historical
    /// setting name so installed configurations still load.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signed_ingress: Option<SignedIngress>,
}

#[derive(Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SignedIngress {
    pub listen: SocketAddr,
    pub proxy_ip: std::net::IpAddr,
}

impl Runtime {
    pub fn threads(&self) -> usize {
        self.worker_threads.unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |n| n.get().min(8)))
    }
}

#[derive(Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Routing {
    pub session_ttl_secs: u64,
    pub state_ttl_secs: u64,
    pub max_sessions_per_model: usize,
    pub max_state_entries: usize,
    pub strict_file_ownership: bool,
    pub user_id_fallback: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub default_models: BTreeMap<Api, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto: Option<AutoRouting>,
}

impl Default for Routing {
    fn default() -> Self {
        Self {
            session_ttl_secs: 3600,
            state_ttl_secs: 86400,
            max_sessions_per_model: 10000,
            max_state_entries: 100000,
            strict_file_ownership: true,
            user_id_fallback: false,
            default_models: BTreeMap::new(),
            auto: None,
        }
    }
}

pub const AUTO_MODEL: &str = "auto";

#[derive(Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AutoRouting {
    pub mode: AutoMode,
    pub baseline_model: String,
    pub economy_model: String,
    /// Minimum System One score in basis points (9500 = 0.95).
    pub economy_threshold_bps: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lm_studio: Option<LmStudio>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoMode {
    Off,
    Shadow,
    Enforce,
}

#[derive(Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LmStudio {
    pub base_url: String,
    pub model: String,
    pub token_env: Option<String>,
    pub timeout_ms: u64,
    pub max_in_flight: usize,
    pub max_input_bytes: usize,
}

#[derive(Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Limits {
    pub max_open_requests: usize,
    pub max_json_bytes: usize,
    pub buffered_json_budget_bytes: usize,
    pub max_upload_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self { max_open_requests: 1024, max_json_bytes: 64 * 1024 * 1024, buffered_json_budget_bytes: 256 * 1024 * 1024, max_upload_bytes: 512 * 1024 * 1024 }
    }
}

#[derive(Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Transport {
    pub connect_timeout_ms: u64,
    pub header_timeout_ms: Option<u64>,
    pub body_idle_timeout_ms: Option<u64>,
    pub json_body_idle_timeout_ms: Option<u64>,
    pub pool_idle_timeout_secs: u64,
    pub pool_max_idle_per_host: usize,
    pub health_interval_ms: u64,
    pub health_timeout_ms: u64,
    pub shutdown_timeout_secs: u64,
}

impl Default for Transport {
    fn default() -> Self {
        Self {
            connect_timeout_ms: 10000,
            header_timeout_ms: None,
            body_idle_timeout_ms: None,
            json_body_idle_timeout_ms: Some(60_000),
            pool_idle_timeout_secs: 90,
            pool_max_idle_per_host: 128,
            health_interval_ms: 10000,
            health_timeout_ms: 2000,
            shutdown_timeout_secs: 30,
        }
    }
}

/// The event servers and how apibond fits its traffic into events.
#[derive(Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Events {
    /// Optional data lanes per pool. Each gateway lane has a producer and a fan-out.
    /// Worker lanes use one producer on the assigning server. Zero keeps only the core connections.
    pub pool_max_lanes: usize,
    /// Return idle expansion sockets to the server after this many seconds.
    pub pool_idle_secs: u64,
    /// Every event server (`host:port`). Both programs connect to all of them.
    pub servers: Vec<String>,
    /// The environment variable holding the event-server service token. `None`: empty token.
    pub token_env: Option<String>,
    /// How long a call may take until its answer starts: waiting in the event
    /// server's queue, for backend capacity and for its body parts. The
    /// gateway answers 504 past it and deletes the call if it still waits.
    pub call_deadline_ms: u64,
    /// Gateway: the longest gap between two parts of an answer once it
    /// started. `None` (the default, as the original sets no inference
    /// deadline): no limit. An upstream that sends its response head first
    /// and the body minutes later (non-streaming reasoning, long OCR) must not
    /// be cut; the 300 s default this had cut such answers (2026-11-28).
    pub answer_idle_ms: Option<u64>,
    /// Worker: how long one call may run, streaming included.
    pub run_limit_ms: u64,
    /// Request bodies up to this size travel inside the call event; larger ones as a part series.
    pub inline_body_bytes: usize,
    /// The size of one part of a series.
    pub part_bytes: usize,
    /// Gateway: answer events a response may fall behind its client before
    /// the gateway cuts it (a slow client): the fan-out member's buffer. The
    /// event side never waits.
    pub fragment_backlog: usize,
    /// Responses with a known length up to this size come back in the result event alone.
    pub inline_response_bytes: usize,
    /// The largest body slice one fragment carries.
    pub fragment_bytes: usize,
    /// Worker: where parts are stored until their call consumes them.
    pub parts_dir: String,
    /// Single-worker deployments only. Zero keeps the shared file store.
    pub part_memory_bytes: usize,
    /// Worker: a series untouched this long is removed when a new series starts.
    pub series_keep_secs: u64,
    /// Worker: calls run at once. `None`: the sum of the backends' capacities.
    pub slots: Option<u32>,
    /// Worker: parts stored at once.
    pub part_slots: u32,
    /// Worker: a call whose event failed this many times (lease expiries,
    /// crashed runs) is answered with an error instead of run again. The event
    /// servers only count failures; the limit is the worker's (ruvent plan 9.15).
    pub max_failures: u16,
}

impl Default for Events {
    fn default() -> Self {
        Self {
            servers: vec!["127.0.0.1:7400".into()],
            pool_max_lanes: 2048,
            pool_idle_secs: 60,
            token_env: None,
            call_deadline_ms: 600_000,
            answer_idle_ms: None,
            run_limit_ms: 3_600_000,
            inline_body_bytes: 8 * 1024 * 1024,
            part_bytes: 4 * 1024 * 1024,
            fragment_backlog: 4096,
            inline_response_bytes: 1024 * 1024,
            fragment_bytes: 1024 * 1024,
            parts_dir: "work/parts".into(),
            part_memory_bytes: 0,
            series_keep_secs: 600,
            slots: None,
            part_slots: 16,
            max_failures: 5,
        }
    }
}

#[derive(Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BackendConfig {
    pub base_url: String,
    pub apis: Vec<Api>,
    #[serde(default = "capacity")]
    pub capacity: usize,
    #[serde(default = "cooldown")]
    pub cooldown_ms: u64,
    #[serde(default)]
    pub auth: BackendAuth,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    pub health_path: Option<String>,
    pub queue_path: Option<String>,
}

fn capacity() -> usize {
    64
}

fn cooldown() -> u64 {
    3000
}

#[derive(Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BackendAuth {
    #[serde(default)]
    pub scheme: AuthScheme,
    pub env: Option<String>,
}

#[derive(Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AuthScheme {
    #[default]
    None,
    Auto,
    Bearer,
    #[serde(alias = "x-api-key")]
    XApiKey,
    ModuToken,
}

#[derive(Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ModelConfig {
    #[serde(default)]
    pub allow_raw: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub priority_first: bool,
    pub backends: Vec<Binding>,
}

#[derive(Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub backend: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<i64>,
    /// Absent means the backend has no per-model capability declaration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<Vec<apibond_wire::Capability>>,
}

fn unique_map<'de, D, T>(d: D) -> std::result::Result<BTreeMap<String, T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct Unique<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for Unique<T> {
        type Value = BTreeMap<String, T>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("map with unique names")
        }
        fn visit_map<M: serde::de::MapAccess<'de>>(self, mut m: M) -> std::result::Result<Self::Value, M::Error> {
            let mut result = BTreeMap::new();
            while let Some((key, value)) = m.next_entry::<String, T>()? {
                if result.insert(key, value).is_some() {
                    return Err(serde::de::Error::custom("duplicate configuration name"));
                }
            }
            Ok(result)
        }
    }
    d.deserialize_map(Unique(std::marker::PhantomData))
}
