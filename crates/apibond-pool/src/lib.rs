//! Data connections only. Control traffic and worker admission keep their base connections.
//! Expansion is opportunistic: a server refusing more sockets must not block a request.
use apibond_config::Events;
use parking_lot::Mutex;
use ruvent_client::link::{Connector, Expansion};
use ruvent_client::producer::{Producer, ProducerConfig};
use ruvent_client::servers::{Server, ServerList, Servers};
use ruvent_proxy::{Fanout, FanoutConfig, Upstream};
use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::Instant;

#[derive(Clone)]
struct Follow(watch::Receiver<BTreeSet<Server>>);
impl ServerList for Follow {
    fn watch(&self) -> watch::Receiver<BTreeSet<Server>> {
        self.0.clone()
    }
}

struct Line {
    producer: Producer,
    fanout: Option<Fanout>,
    connector: Arc<Expansion>,
    users: AtomicUsize,
    idle_since: Mutex<Instant>,
}

impl Line {
    fn ready(&self) -> bool {
        self.producer.is_ready() && self.fanout.as_ref().is_none_or(Fanout::is_ready)
    }
    fn load(&self) -> u64 {
        let bytes: u64 = self.producer.unacked().iter().map(|(_, n)| n).sum();
        bytes.saturating_add((self.users.load(Ordering::Relaxed) as u64).saturating_mul(64 * 1024))
    }
    fn lease(self: &Arc<Self>) -> Lease {
        self.users.fetch_add(1, Ordering::Relaxed);
        Lease(self.clone())
    }
}

/// Keep the same connection for the entire stream, including cancellation and error paths.
pub struct Lease(Arc<Line>);
impl Lease {
    pub fn producer(&self) -> &Producer {
        &self.0.producer
    }
    pub fn fanout(&self) -> Option<&Fanout> {
        self.0.fanout.as_ref()
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        let mut idle = self.0.idle_since.lock();
        if self.0.users.fetch_sub(1, Ordering::Release) == 1 {
            *idle = Instant::now();
        }
    }
}

#[derive(serde::Serialize)]
pub struct Stats {
    pub lanes: usize,
    pub ready: usize,
    pub active: usize,
    pub opened: u64,
    pub refused: u64,
    pub shared: u64,
    pub fallback: u64,
}

#[derive(Default)]
struct State {
    lines: Vec<Arc<Line>>,
    cooldown: Option<Instant>,
    opened: u64,
    refused: u64,
    shared: u64,
    fallback: u64,
}

struct Inner {
    connector: Arc<dyn Connector>,
    servers: Follow,
    credential: String,
    fanout: Option<FanoutConfig>,
    max: usize,
    idle: Duration,
    state: Mutex<State>,
}

impl Inner {
    fn start(&self, state: &mut State) -> Arc<Line> {
        let connector = Arc::new(Expansion::new(self.connector.clone()));
        let producer = Producer::start(connector.clone(), &self.servers, ProducerConfig { credential: self.credential.clone(), unacked_bytes: 16 << 20, ..Default::default() });
        let fanout = self.fanout.map(|cfg| Fanout::start(cfg, Upstream::new(connector.clone(), self.servers.clone()).credential(self.credential.clone())));
        let line = Arc::new(Line { producer, fanout, connector, users: AtomicUsize::new(0), idle_since: Mutex::new(Instant::now()) });
        state.opened += 1;
        state.lines.push(line.clone());
        line
    }

    fn sweep(&self, state: &mut State) {
        let mut rejected = 0;
        state.lines.retain(|line| {
            if line.users.load(Ordering::Acquire) > 0 {
                return true;
            }
            let refused = line.connector.budget_refusals();
            if refused > 0 || line.producer.refused().is_some() {
                rejected += refused.max(1);
                return false;
            }
            line.idle_since.lock().elapsed() < self.idle || line.producer.unacked().iter().any(|(_, n)| *n != 0)
        });
        if rejected > 0 {
            state.refused += rejected;
            state.cooldown = Some(Instant::now() + Duration::from_secs(2));
        }
    }
}

#[derive(Clone)]
pub struct Pool(Arc<Inner>);
impl Pool {
    pub fn gateway(connector: Arc<dyn Connector>, servers: &dyn ServerList, credential: String, events: &Events) -> Self {
        let config = FanoutConfig { member_buffer: events.fragment_backlog, ..Default::default() };
        Self::new(connector, servers, credential, events, Some(config), 3)
    }

    pub fn replies(connector: Arc<dyn Connector>, server: &str, credential: String, events: &Events) -> Self {
        Self::new(connector, &Servers::new([server]), credential, events, None, 6)
    }

    fn new(connector: Arc<dyn Connector>, servers: &dyn ServerList, credential: String, events: &Events, fanout: Option<FanoutConfig>, warm: usize) -> Self {
        let inner =
            Arc::new(Inner { connector, servers: Follow(servers.watch()), credential, fanout, max: events.pool_max_lanes, idle: Duration::from_secs(events.pool_idle_secs), state: Mutex::default() });
        for _ in 0..warm.min(inner.max) {
            inner.start(&mut inner.state.lock());
        }
        let weak = Arc::downgrade(&inner);
        let interval = inner.idle.min(Duration::from_secs(2));
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(interval).await;
                let Some(pool) = weak.upgrade() else { return };
                pool.sweep(&mut pool.state.lock());
            }
        });
        Self(inner)
    }

    pub fn stats(&self) -> Stats {
        let state = self.0.state.lock();
        Stats {
            lanes: state.lines.len(),
            ready: state.lines.iter().filter(|l| l.ready()).count(),
            active: state.lines.iter().map(|l| l.users.load(Ordering::Relaxed)).sum(),
            opened: state.opened,
            refused: state.refused,
            shared: state.shared,
            fallback: state.fallback,
        }
    }

    /// Reserve a new line before waiting for the handshake. Callers arriving during
    /// a burst can use established connections while handshakes are in flight.
    pub async fn acquire(&self) -> Option<Lease> {
        let pending = {
            let mut state = self.0.state.lock();
            if let Some(line) = state.lines.iter().find(|l| l.users.load(Ordering::Acquire) == 0 && l.ready() && l.connector.budget_refusals() == 0) {
                return Some(line.lease());
            }
            self.0.sweep(&mut state);
            let room = state.lines.len() < self.0.max && state.cooldown.is_none_or(|t| t <= Instant::now());
            if room && state.lines.iter().filter(|l| !l.ready()).take(8).count() < 8 { Some(self.0.start(&mut state).lease()) } else { None }
        };
        if let Some(lease) = pending {
            let ready = async {
                lease.producer().ready().await
                    && match lease.fanout() {
                        Some(f) => f.ready().await,
                        None => true,
                    }
            };
            if tokio::time::timeout(Duration::from_millis(25), ready).await == Ok(true) && lease.0.ready() {
                return Some(lease);
            }
        }
        let mut state = self.0.state.lock();
        self.0.sweep(&mut state);
        let selected = state.lines.iter().filter(|l| l.ready() && l.connector.budget_refusals() == 0).min_by_key(|l| l.load()).map(|l| l.lease());
        if selected.is_some() {
            state.shared += 1;
        } else {
            state.fallback += 1;
        }
        selected
    }
}
