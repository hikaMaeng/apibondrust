use super::{HostedTool, Server, ServerConfig};
use crate::errors::{ApiError, failure};
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use parking_lot::RwLock;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Mutex, mpsc};
use tokio::task::JoinHandle;

const MAX_FILE_SIZE: u64 = 256 * 1024;
const MAX_SERVERS: usize = 16;
const RESCAN_INTERVAL: Duration = Duration::from_secs(30);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct File {
    mcp_servers: BTreeMap<String, ServerConfig>,
}

pub(crate) struct Profile {
    servers: Vec<Arc<Server>>,
}

impl Profile {
    pub(super) async fn tools(&self) -> Result<Vec<HostedTool>, ApiError> {
        let tools = futures_util::future::try_join_all(self.servers.iter().map(Server::tools)).await?;
        let count = tools.iter().map(Vec::len).sum::<usize>();
        if count > 128 {
            return Err(failure(502, "MCP profile advertises more than 128 tools"));
        }
        Ok(tools.into_iter().flatten().collect())
    }
}

struct Entry {
    bytes: Vec<u8>,
    profile: Option<Arc<Profile>>,
}

type Entries = Arc<RwLock<BTreeMap<String, Arc<Entry>>>>;

pub(crate) struct Profiles {
    entries: Entries,
    _watcher: Option<RecommendedWatcher>,
    refresh: JoinHandle<()>,
}

impl Drop for Profiles {
    fn drop(&mut self) {
        self.refresh.abort();
    }
}

impl Profiles {
    pub(crate) fn start(config: &Path, aliases: impl Iterator<Item = String>) -> Result<Self, String> {
        let directory = Arc::new(config.parent().ok_or("configuration path has no parent")?.to_owned());
        let key = |name: &str| if cfg!(windows) { name.to_lowercase() } else { name.to_owned() };
        let primary = key(config.file_name().and_then(|name| name.to_str()).unwrap_or(""));
        let mut names = BTreeSet::new();
        let files: BTreeMap<String, PathBuf> = aliases
            .map(|alias| {
                let mut name = filename(&alias);
                if key(&name) == primary || !names.insert(key(&name)) {
                    name = hashed_filename(&alias);
                    names.insert(key(&name));
                }
                (alias, directory.join(name))
            })
            .collect();
        let (wake, mut changes) = mpsc::channel(1);
        let watcher = if files.is_empty() {
            None
        } else {
            let names = Arc::new(names);
            let try_watch = || -> notify::Result<_> {
                let mut watcher = notify::recommended_watcher(move |result: notify::Result<notify::Event>| match result {
                    Ok(event)
                        if event.need_rescan()
                            || matches!(event.kind, EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_))
                                && event.paths.iter().any(|path| path.file_name().and_then(|name| name.to_str()).is_some_and(|name| names.contains(&key(name)))) =>
                    {
                        let _ = wake.try_send(());
                    }
                    Err(_) => {
                        let _ = wake.try_send(());
                    }
                    _ => {}
                })?;
                watcher.watch(&directory, RecursiveMode::NonRecursive)?;
                Ok(watcher)
            };
            try_watch().map_err(|error| tracing::warn!(%error, "MCP profile watcher unavailable; using periodic reconciliation")).ok()
        };
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .build()
            .map_err(|error| format!("initialize MCP HTTP client: {error}"))?;
        let entries = Entries::default();
        let scan = Arc::new(Scan { files, directory, client, entries: entries.clone() });
        scan.refresh();
        let refresh = tokio::spawn(async move {
            let mut watched = true;
            let mut reconcile = tokio::time::interval_at(tokio::time::Instant::now() + RESCAN_INTERVAL, RESCAN_INTERVAL);
            reconcile.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    _ = reconcile.tick() => {}
                    message = changes.recv(), if watched => {
                        if message.is_none() {
                            watched = false;
                            continue;
                        }
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        while changes.try_recv().is_ok() {}
                    }
                }
                let scan = scan.clone();
                if tokio::task::spawn_blocking(move || scan.refresh()).await.is_err() {
                    tracing::warn!("MCP profile scan did not finish");
                }
            }
        });
        Ok(Self { entries, _watcher: watcher, refresh })
    }

    pub(crate) fn get(&self, alias: &str) -> Result<Option<Arc<Profile>>, ApiError> {
        let entries = self.entries.read();
        let profile = entries.get(alias).map(|entry| entry.profile.clone().ok_or_else(|| failure(503, "the model's MCP profile is invalid"))).transpose()?;
        Ok(profile.filter(|profile| !profile.servers.is_empty()))
    }
}

struct Scan {
    files: BTreeMap<String, PathBuf>,
    directory: Arc<PathBuf>,
    client: reqwest::Client,
    entries: Entries,
}

impl Scan {
    fn refresh(&self) {
        let old = self.entries.read().clone();
        let next = self
            .files
            .iter()
            .filter_map(|(alias, path)| {
                let entry = match read(path) {
                    Ok(bytes) => {
                        if let Some(previous) = old.get(alias).filter(|entry| entry.bytes == bytes && !bytes.is_empty()) {
                            return Some((alias.clone(), previous.clone()));
                        }
                        let profile = self.parse(&bytes).map_err(|reason| tracing::warn!(%alias, %reason, "invalid MCP profile")).ok().map(Arc::new);
                        Arc::new(Entry { bytes, profile })
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
                    Err(error) => {
                        if old.get(alias).is_none_or(|entry| entry.profile.is_some()) {
                            tracing::warn!(%alias, %error, "cannot read MCP profile");
                        }
                        Arc::new(Entry { bytes: Vec::new(), profile: None })
                    }
                };
                Some((alias.clone(), entry))
            })
            .collect();
        let previous = std::mem::replace(&mut *self.entries.write(), next);
        drop(previous);
    }

    fn parse(&self, bytes: &[u8]) -> Result<Profile, &'static str> {
        let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
        let file: File = serde_json::from_slice(bytes).map_err(|_| "expected an mcpServers object")?;
        let active = file.mcp_servers.into_iter().filter(|(_, config)| !config.disabled);
        let servers = active
            .map(|(name, config)| {
                apibond_config::valid_id(&name).map_err(|_| "invalid MCP server identifier")?;
                config.validate()?;
                Ok(Arc::new(Server { name, config, directory: self.directory.clone(), client: self.client.clone(), connection: Mutex::new(None) }))
            })
            .collect::<Result<Vec<_>, &'static str>>()?;
        if servers.len() > MAX_SERVERS {
            return Err("a profile may contain at most 16 enabled MCP servers");
        }
        Ok(Profile { servers })
    }
}

fn read(path: &Path) -> io::Result<Vec<u8>> {
    let metadata = path.symlink_metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_FILE_SIZE {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "expected a regular MCP profile no larger than 256 KiB"));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)?.take(MAX_FILE_SIZE + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE_SIZE {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "MCP profile exceeded 256 KiB while reading"));
    }
    Ok(bytes)
}

fn hashed_filename(alias: &str) -> String {
    let digest = Sha256::digest(alias);
    let suffix: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("%{suffix}.json")
}

fn filename(alias: &str) -> String {
    let valid_component = !alias.chars().any(|c| matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '%'));
    let windows_device = matches!(
        alias.split('.').next().unwrap_or("").to_ascii_uppercase().as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "COM1" | "COM2" | "COM3" | "COM4" | "COM5" | "COM6" | "COM7" | "COM8" | "COM9" | "LPT1" | "LPT2" | "LPT3" | "LPT4" | "LPT5" | "LPT6" | "LPT7" | "LPT8" | "LPT9"
    );
    if !valid_component || windows_device || alias.len() > 200 || matches!(alias, "." | "..") {
        return hashed_filename(alias);
    }
    format!("{alias}.json")
}
