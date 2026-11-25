//! The worker's two services on the event servers.
//!
//! | channel | types | slots (the window) | what a run does |
//! | --- | --- | --- | --- |
//! | `apibond.call` | `call` | `events.slots`, default the sum of backend capacities | routes and relays one call ([`crate::relay`]) |
//! | `apibond.status` | `status` | 2 | answers `GET /status` (never behind calls) |
//! | `apibond.part` | `part` | `events.part_slots` | stores one body part ([`crate::parts`]) |
//!
//! The window is the worker's acceptance in advance (plan 2.4): the event
//! server assigns a call only while a slot is free, so a worker never takes
//! work it has no backend room for, and nothing is offered and refused.

use crate::parts::PartStore;
use crate::relay::Relay;
use apibond_wire::PartHead;
use apibond_wire::names::{CALL, CALL_CHANNEL, PART, PART_CHANNEL, STATUS, STATUS_CHANNEL};
use ruvent_client::worker::{Context, Retry, Service};
use std::sync::Arc;
use std::time::Duration;

/// The lease asked in `Join`; the SDK extends it at half for as long as a run lasts.
const LEASE: Duration = Duration::from_secs(30);

pub fn calls(relay: &Arc<Relay>, slots: u32) -> Service {
    let run_limit = Duration::from_millis(relay.events.call_deadline_ms) + LEASE;
    let call = relay.clone();
    Service::new(CALL_CHANNEL).slots(slots).lease(LEASE).run_limit(run_limit).on(CALL, move |cx| call.clone().handle(cx))
}

pub fn status(relay: &Arc<Relay>) -> Service {
    let status = relay.clone();
    Service::new(STATUS_CHANNEL).slots(2).lease(LEASE).on(STATUS, move |cx| status.clone().status(cx))
}

pub fn parts(store: &Arc<PartStore>, slots: u32) -> Service {
    let store = store.clone();
    Service::new(PART_CHANNEL).slots(slots).lease(LEASE).on(PART, move |cx| store_part(store.clone(), cx))
}

async fn store_part(store: Arc<PartStore>, cx: Context) -> Result<(), Retry> {
    match PartHead::decode(cx.payload()) {
        Ok((head, bytes)) => match store.put(&head, &bytes).await {
            Ok(_) => Ok(()),
            // The disk is not this event's fault: try again shortly, failure count unchanged.
            Err(error) => Err(Retry::later(Duration::from_millis(200)).because(format!("cannot store part: {error}"))),
        },
        Err(error) => {
            // A malformed part can never be stored: complete it; its call ends at its deadline.
            tracing::warn!(%error, "dropping a malformed part");
            Ok(())
        }
    }
}
