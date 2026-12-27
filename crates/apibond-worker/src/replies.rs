//! The claim and final completion stay on the SDK work connection. Each stream
//! borrows one producer pinned to the server that issued its claim.
use apibond_config::Events;
use apibond_pool::{Lease, Pool};
use apibond_wire::names::FRAGMENT;
use futures_util::future::BoxFuture;
use parking_lot::Mutex;
use ruvent_client::link::Connector;
use ruvent_client::producer::ProducerError;
use ruvent_client::servers::{Server, ServerList};
use ruvent_client::worker::Context;
use ruvent_contract::Envelope;
use std::{collections::BTreeMap, sync::Arc, time::Duration};
use tokio::task::JoinHandle;

pub(crate) struct Replies {
    window: usize,
    timeout: Duration,
    pools: Arc<Mutex<BTreeMap<Server, Pool>>>,
    watch: JoinHandle<()>,
}

impl Drop for Replies {
    fn drop(&mut self) {
        self.watch.abort();
    }
}

impl Replies {
    pub fn new(connector: Arc<dyn Connector>, servers: &dyn ServerList, credential: String, events: Events) -> Self {
        let window = events.fragment_backlog;
        let timeout = Duration::from_millis(events.call_deadline_ms);
        let mut list = servers.watch();
        let pools = Arc::new(Mutex::new(BTreeMap::new()));
        let active = pools.clone();
        let update = move |names: &std::collections::BTreeSet<Server>| {
            let mut pools = active.lock();
            pools.retain(|name, _| names.contains(name));
            for name in names {
                pools.entry(name.clone()).or_insert_with(|| Pool::replies(connector.clone(), name, credential.clone(), &events));
            }
        };
        update(&list.borrow_and_update());
        let watch = tokio::spawn(async move {
            while list.changed().await.is_ok() {
                update(&list.borrow_and_update());
            }
        });
        Self { pools, watch, window, timeout }
    }

    pub fn stats(&self) -> BTreeMap<Server, apibond_pool::Stats> {
        self.pools.lock().iter().map(|(name, pool)| (name.clone(), pool.stats())).collect()
    }

    pub async fn stream<'a>(&self, cx: &'a Context) -> Stream<'a> {
        let pool = self.pools.lock().get(cx.server()).cloned();
        let lease = match pool {
            Some(p) => p.acquire().await,
            None => None,
        };
        Stream { cx, lease, last: None, window: self.window, pending: 0, timeout: self.timeout }
    }
}

pub(super) struct Stream<'a> {
    window: usize,
    pending: usize,
    timeout: Duration,
    cx: &'a Context,
    lease: Option<Lease>,
    last: Option<BoxFuture<'static, Result<(), ProducerError>>>,
}

impl Stream<'_> {
    pub async fn fragment(&mut self, payload: Vec<u8>) -> Result<(), ()> {
        let event = Envelope::dispatch(self.cx.channel(), FRAGMENT, payload);
        let Some(line) = &self.lease else { return self.cx.emit_now(event).await.map_err(|_| ()) };
        let producer = line.producer();
        if !producer.is_ready() {
            return Err(());
        }
        let (_, commit) = tokio::time::timeout(self.timeout, producer.send_tracked(event)).await.map_err(|_| ())?.map_err(|_| ())?;
        self.last = Some(Box::pin(commit));
        self.pending += 1;
        if self.pending >= self.window && !self.committed().await {
            return Err(());
        }
        Ok(())
    }

    // A cumulative acknowledgement covers this stream's earlier fragments.
    // Waiting for the entire producer to drain could stall behind another stream.
    pub async fn committed(&mut self) -> bool {
        self.pending = 0;
        match self.last.take() {
            None => true,
            Some(last) => matches!(tokio::time::timeout(self.timeout, last).await, Ok(Ok(()))),
        }
    }
}
