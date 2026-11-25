//! Cancellation: the gateway's client went away, so the relay of that call
//! stops and its backend capacity is given back.
//!
//! The gateway registers a dispatch event on [`apibond_wire::names::CANCEL_CHANNEL`]
//! carrying the call's `correlation`. The worker observes that channel on
//! every event server (one subscription per server) and wakes the relay.
//! A cancel that arrives before its call started is remembered (bounded) so
//! the call, when started, ends at once instead of running for nobody.
//!
//! | state | key | scope | lifetime | bound | cleared by |
//! | --- | --- | --- | --- | --- | --- |
//! | running relays | correlation → wake-up | worker | relay start ~ relay end ([`Registration`] drop) | call slots | the registration |
//! | early cancels | correlation | worker | cancel seen ~ its call starts, or LRU eviction | [`EARLY`] | the call's start, LRU |

use apibond_wire::names::CANCEL_CHANNEL;
use lru::LruCache;
use parking_lot::Mutex;
use ruvent::{EventId, Target};
use ruvent_client::link::Connector;
use ruvent_client::observer::{Observed, Observer, ObserverConfig};
use ruvent_client::servers::ServerList;
use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::sync::Arc;
use tokio::sync::Notify;
use tokio::task::JoinHandle;

/// How many cancels of calls not yet started are remembered.
pub const EARLY: usize = 4096;

pub struct CancelBook {
    running: Mutex<HashMap<EventId, Arc<Notify>>>,
    early: Mutex<LruCache<EventId, ()>>,
}

impl Default for CancelBook {
    fn default() -> Self {
        CancelBook { running: Mutex::default(), early: Mutex::new(LruCache::new(NonZeroUsize::new(EARLY).expect("non-zero"))) }
    }
}

/// A running relay's place in the book.
pub struct Registration {
    book: Arc<CancelBook>,
    correlation: EventId,
    pub wake: Arc<Notify>,
    /// The cancel came before the call started.
    pub already: bool,
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.book.running.lock().remove(&self.correlation);
    }
}

impl CancelBook {
    pub fn register(self: &Arc<Self>, correlation: EventId) -> Registration {
        let wake = Arc::new(Notify::new());
        self.running.lock().insert(correlation, wake.clone());
        let already = self.early.lock().pop(&correlation).is_some();
        Registration { book: self.clone(), correlation, wake, already }
    }

    pub fn cancel(&self, correlation: EventId) {
        let running = self.running.lock().get(&correlation).cloned();
        match running {
            // `notify_one` keeps a permit: a relay not yet waiting still sees it.
            Some(wake) => wake.notify_one(),
            None => {
                self.early.lock().put(correlation, ());
            }
        }
    }

    /// Observes the cancel channel on every server and feeds the book.
    pub fn watch(self: &Arc<Self>, connector: Arc<dyn Connector>, servers: &dyn ServerList, credential: String) -> (Observer, JoinHandle<()>) {
        let (observer, mut stream) = Observer::start(connector, servers, ObserverConfig { credential, ..ObserverConfig::default() });
        let book = self.clone();
        let subscriber = observer.clone();
        let task = tokio::spawn(async move {
            if let Err(refusal) = subscriber.subscribe(Target::Channel(CANCEL_CHANNEL.into())).await {
                tracing::warn!(?refusal, "cannot subscribe to the cancel channel; client disconnects will not stop relays");
            }
            while let Some(observed) = stream.recv().await {
                if let Observed::Delivery { event, .. } = observed
                    && let Some(correlation) = event.correlation
                {
                    book.cancel(correlation);
                }
            }
        });
        (observer, task)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_cancel_wakes_its_relay_and_an_early_one_is_remembered() {
        let book = Arc::new(CancelBook::default());
        let id = EventId::new_v7();
        let registration = book.register(id);
        assert!(!registration.already);
        book.cancel(id);
        tokio::time::timeout(std::time::Duration::from_secs(1), registration.wake.notified()).await.unwrap();
        drop(registration);
        let early = EventId::new_v7();
        book.cancel(early);
        assert!(book.register(early).already);
        assert!(!book.register(early).already, "remembered once");
    }
}
