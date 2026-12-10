//! Cancellation: the gateway's client went away, so the relay of that call
//! stops and its backend capacity is given back.
//!
//! Every request is a channel of its own: the call waits on it and its
//! answer goes there. The gateway cancels by dispatching an event of type
//! [`CANCEL`] on that channel — and deletes the call if it is still waiting,
//! so a call cancelled before it started never runs. The worker subscribes
//! the channel of each call it runs, for as long as the run lasts (one
//! observation subscription per event server, taken before the backend is
//! asked), and wakes the relay.
//!
//! The subscription also hands back the worker's own fragments and outcome
//! on that channel; they are dropped here. A cancel sent between the call's
//! assignment and the moment its subscription took effect is not seen: that
//! relay runs to its end for nobody (the gateway already left).
//!
//! | state | key | scope | lifetime | bound | cleared by |
//! | --- | --- | --- | --- | --- | --- |
//! | running relays | request channel → wake-up | worker | relay start ~ relay end ([`Registration`] drop) | call slots | the registration |

use apibond_wire::names::CANCEL;
use parking_lot::Mutex;
use ruvent_client::link::Connector;
use ruvent_client::observer::{Observed, Observer, ObserverConfig};
use ruvent_client::servers::ServerList;
use ruvent_contract::Channel;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::Notify;
use tokio::task::JoinHandle;

pub struct CancelBook {
    running: Mutex<HashMap<Channel, Arc<Notify>>>,
    /// Subscribes each running call's channel. `None`: nothing observed (tests).
    observer: Option<Observer>,
}

/// A running relay's place in the book. Dropping it lets the channel go.
pub struct Registration {
    book: Arc<CancelBook>,
    channel: Channel,
    pub wake: Arc<Notify>,
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.book.running.lock().remove(&self.channel);
        if let (Some(observer), Ok(handle)) = (self.book.observer.clone(), tokio::runtime::Handle::try_current()) {
            let channel = self.channel;
            handle.spawn(async move {
                let _ = observer.unsubscribe(channel).await;
            });
        }
    }
}

impl CancelBook {
    /// A book that observes nothing: cancels come only through [`CancelBook::cancel`].
    pub fn detached() -> Arc<Self> {
        Arc::new(CancelBook { running: Mutex::default(), observer: None })
    }

    /// A book whose running calls' channels are observed on every server.
    pub fn watch(connector: Arc<dyn Connector>, servers: &dyn ServerList, credential: String) -> (Arc<Self>, JoinHandle<()>) {
        let (observer, mut stream) = Observer::start(connector, servers, ObserverConfig { credential, ..ObserverConfig::default() });
        let book = Arc::new(CancelBook { running: Mutex::default(), observer: Some(observer) });
        let feeding = book.clone();
        let task = tokio::spawn(async move {
            while let Some(observed) = stream.recv().await {
                if let Observed::Delivery { event, .. } = observed
                    && event.event_type == CANCEL
                {
                    feeding.cancel(event.channel);
                }
            }
        });
        (book, task)
    }

    /// Registers a call that starts now and subscribes its channel. Returns
    /// once the subscription took effect on the connected servers (or failed:
    /// the relay then runs without cancellation, as it would with no server).
    pub async fn register(self: &Arc<Self>, channel: Channel) -> Registration {
        let wake = Arc::new(Notify::new());
        self.running.lock().insert(channel, wake.clone());
        let registration = Registration { book: self.clone(), channel, wake };
        if let Some(observer) = &self.observer
            && let Err(refusal) = observer.subscribe(channel).await
        {
            tracing::warn!(?refusal, %channel, "cannot subscribe the call's channel; a client disconnect will not stop this relay");
        }
        registration
    }

    pub fn cancel(&self, channel: Channel) {
        if let Some(wake) = self.running.lock().get(&channel).cloned() {
            // `notify_one` keeps a permit: a relay not yet waiting still sees it.
            wake.notify_one();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_cancel_wakes_its_relay_and_one_for_no_running_call_is_dropped() {
        let book = CancelBook::detached();
        let channel = Channel::new();
        let registration = book.register(channel).await;
        book.cancel(channel);
        tokio::time::timeout(std::time::Duration::from_secs(1), registration.wake.notified()).await.unwrap();
        drop(registration);
        assert!(book.running.lock().is_empty(), "the registration is gone with its relay");
        book.cancel(Channel::new());
        assert!(book.running.lock().is_empty(), "a cancel for no running call leaves nothing behind");
    }
}
