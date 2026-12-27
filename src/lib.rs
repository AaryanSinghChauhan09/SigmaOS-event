// SPDX-License-Identifier: GPL-3.0-or-later
//! SigmaOS-event — typed publish/subscribe event bus.
//!
//! [`EventBus`] routes [`Event`]s to topic subscribers plus `*` wildcard
//! listeners, supports unsubscribe, and keeps a bounded history ring for
//! instrumentation/replay.
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// A single published event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    /// Monotonic sequence number assigned by the bus.
    pub seq: u64,
    /// Topic/channel the event was published to.
    pub topic: String,
    /// Free-form payload.
    pub payload: String,
    /// Unix timestamp (seconds) at publish time.
    pub timestamp: u64,
}

impl Event {
    fn new(seq: u64, topic: &str, payload: &str) -> Self {
        Self {
            seq,
            topic: topic.to_string(),
            payload: payload.to_string(),
            timestamp: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
        }
    }
}

/// Subscription handle; dropping unsubscribes.
pub struct Subscription {
    id: u64,
    bus: Arc<EventBusInner>,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.bus.unsubscribe(self.id);
    }
}

impl EventBusInner {
    fn unsubscribe(&self, id: u64) {
        self.subs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
    }
}

type Handler = Arc<dyn Fn(&Event) + Send + Sync>;

struct EventBusInner {
    next_seq: AtomicU64,
    subs: Mutex<BTreeMap<u64, (String, Handler)>>,
    history: Mutex<VecDeque<Event>>,
    history_cap: usize,
    delivered: AtomicU64,
}

/// Publish/subscribe event bus.
#[derive(Clone)]
pub struct EventBus {
    inner: Arc<EventBusInner>,
}

impl EventBus {
    /// New bus with a history capacity (0 disables history).
    pub fn new(history_cap: usize) -> Self {
        Self {
            inner: Arc::new(EventBusInner {
                next_seq: AtomicU64::new(1),
                subs: Mutex::new(BTreeMap::new()),
                history: Mutex::new(VecDeque::with_capacity(history_cap)),
                history_cap,
                delivered: AtomicU64::new(0),
            }),
        }
    }

    /// Subscribe `handler` to `topic`; `"*"` receives every event.
    /// Returns a handle that unsubscribes on drop.
    pub fn subscribe<F>(&self, topic: &str, handler: F) -> Subscription
    where
        F: Fn(&Event) + Send + Sync + 'static,
    {
        let id = self.inner.next_seq.fetch_add(1, Ordering::Relaxed);
        self.inner
            .subs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, (topic.to_string(), Arc::new(handler)));
        Subscription {
            id,
            bus: Arc::clone(&self.inner),
        }
    }

    /// Publish an event to `topic`.
    ///
    /// Handlers run synchronously in subscription-id order; a panicking
    /// handler is caught so one bad subscriber cannot stall the bus.
    pub fn publish(&self, topic: &str, payload: &str) -> Event {
        let seq = self.inner.next_seq.fetch_add(1, Ordering::Relaxed);
        let ev = Event::new(seq, topic, payload);
        {
            let mut h = self.inner.history.lock().unwrap_or_else(|e| e.into_inner());
            if self.inner.history_cap > 0 {
                if h.len() == self.inner.history_cap {
                    h.pop_front();
                }
                h.push_back(ev.clone());
            }
        }
        let subs = self
            .inner
            .subs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter(|(t, _)| t == topic || t == "*")
            .map(|(_, h)| Arc::clone(h))
            .collect::<Vec<_>>();
        for h in subs {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| h(&ev)));
            if r.is_ok() {
                self.inner.delivered.fetch_add(1, Ordering::Relaxed);
            }
        }
        ev
    }

    /// Recent events, oldest first.
    pub fn history(&self) -> Vec<Event> {
        self.inner
            .history
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect()
    }

    /// Number of live subscriptions.
    pub fn subscriber_count(&self) -> usize {
        self.inner
            .subs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    /// Total handler invocations that returned normally.
    pub fn delivered_count(&self) -> u64 {
        self.inner.delivered.load(Ordering::Relaxed)
    }
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new(64)
    }
}

impl fmt::Debug for EventBus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EventBus")
            .field("subscribers", &self.subscriber_count())
            .field("delivered", &self.delivered_count())
            .field("history", &self.history().len())
            .finish()
    }
}

pub mod sigmaevent;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    #[test]
    fn arrange_act_assert_pub_sub() {
        let bus = EventBus::new(8);
        let seen = Arc::new(StdMutex::new(Vec::new()));
        let seen2 = Arc::clone(&seen);
        let _sub = bus.subscribe("net.link", move |e| {
            seen2.lock().unwrap().push(e.payload.clone());
        });
        bus.publish("net.link", "up");
        bus.publish("net.link", "down");
        bus.publish("other", "ignored");
        assert_eq!(*seen.lock().unwrap(), vec!["up", "down"]);
        assert_eq!(bus.delivered_count(), 2);
    }

    #[test]
    fn act_wildcard_receives_all() {
        let bus = EventBus::new(8);
        let count = Arc::new(AtomicU64::new(0));
        let c = Arc::clone(&count);
        let _sub = bus.subscribe("*", move |_| {
            c.fetch_add(1, Ordering::Relaxed);
        });
        bus.publish("a", "1");
        bus.publish("b", "2");
        assert_eq!(count.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn act_unsubscribe_stops_delivery() {
        let bus = EventBus::new(8);
        let count = Arc::new(AtomicU64::new(0));
        let c = Arc::clone(&count);
        {
            let _sub = bus.subscribe("t", move |_| {
                c.fetch_add(1, Ordering::Relaxed);
            });
            bus.publish("t", "x");
        }
        bus.publish("t", "y");
        assert_eq!(count.load(Ordering::Relaxed), 1);
        assert_eq!(bus.subscriber_count(), 0);
    }

    #[test]
    fn assert_history_bounded_and_ordered() {
        let bus = EventBus::new(3);
        for i in 0..5 {
            bus.publish("t", &i.to_string());
        }
        let h = bus.history();
        assert_eq!(h.len(), 3);
        assert_eq!(h[0].payload, "2");
        assert_eq!(h[2].payload, "4");
        assert!(h[0].seq < h[1].seq && h[1].seq < h[2].seq);
    }

    #[test]
    fn assert_panicking_handler_isolated() {
        let bus = EventBus::new(4);
        let _bad = bus.subscribe("t", |_| panic!("boom"));
        let ok = Arc::new(AtomicU64::new(0));
        let ok2 = Arc::clone(&ok);
        let _good = bus.subscribe("t", move |_| {
            ok2.fetch_add(1, Ordering::Relaxed);
        });
        bus.publish("t", "x");
        assert_eq!(ok.load(Ordering::Relaxed), 1);
    }
}
