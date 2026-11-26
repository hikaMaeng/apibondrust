//! Cancellation: the gateway's client went away, so the relay of that call
//! stops and its backend capacity is given back.
//!
//! The gateway registers a dispatch event on [`apibond_wire::names::CANCEL_CHANNEL`]
//! whose payload is the request's answer channel — the one name gateway and
//! worker both know the request by. The worker observes that channel on
//! every event server (one subscription per server) and wakes the relay.
//! A cancel that arrives before its call started is remembered (bounded) so
//! the call, when started, ends at once instead of running for nobody.
//!
//! | state | key | scope | lifetime | bound | cleared by |
//! | --- | --- | --- | --- | --- | --- |
//! | running relays | answer channel → wake-up | worker | relay start ~ relay end ([`Registration`] drop) | call slots | the registration |
//! | early cancels | answer channel | worker | cancel seen ~ its call starts, or LRU eviction | [`EARLY`] | the call's start, LRU |

use apibond_wire::names::CANCEL_CHANNEL;
use lru::LruCache;
use parking_lot::Mutex;
use ruvent::Target;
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
    running: Mutex<HashMap<String, Arc<Notify>>>,
    early: Mutex<LruCache<String, ()>>,
}

impl Default for CancelBook {
    fn default() -> Self {
        CancelBook { running: Mutex::default(), early: Mutex::new(LruCache::new(NonZeroUsize::new(EARLY).expect("non-zero"))) }
    }
}

/// A running relay's place in the book.
pub struct Registration {
    book: Arc<CancelBook>,
    answer: String,
    pub wake: Arc<Notify>,
    /// The cancel came before the call started.
    pub already: bool,
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.book.running.lock().remove(&self.answer);
    }
}

impl CancelBook {
    pub fn register(self: &Arc<Self>, answer: &str) -> Registration {
        let wake = Arc::new(Notify::new());
        self.running.lock().insert(answer.to_owned(), wake.clone());
        let already = self.early.lock().pop(answer).is_some();
        Registration { book: self.clone(), answer: answer.to_owned(), wake, already }
    }

    pub fn cancel(&self, answer: &str) {
        let running = self.running.lock().get(answer).cloned();
        match running {
            // `notify_one` keeps a permit: a relay not yet waiting still sees it.
            Some(wake) => wake.notify_one(),
            None => {
                self.early.lock().put(answer.to_owned(), ());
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
                    && let Ok(answer) = std::str::from_utf8(&event.payload)
                {
                    book.cancel(answer);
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
        let id = "apibond.answer.a";
        let registration = book.register(id);
        assert!(!registration.already);
        book.cancel(id);
        tokio::time::timeout(std::time::Duration::from_secs(1), registration.wake.notified()).await.unwrap();
        drop(registration);
        let early = "apibond.answer.b";
        book.cancel(early);
        assert!(book.register(early).already);
        assert!(!book.register(early).already, "remembered once");
    }
}
