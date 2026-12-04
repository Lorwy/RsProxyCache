//! Per-subscriber buffering. Admit a request only when all of its lifecycle
//! events can fit, so a slow observer cannot lose an admitted request's end.
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use tokio::sync::{
    Notify,
    broadcast::error::{RecvError, TryRecvError},
};

use crate::events::{Event, event_gap};

const PROGRESS_CAPACITY: usize = 256;
const LIFECYCLE_CAPACITY: usize = 768;
const REQUEST_SLOTS: usize = 3; // started, optional error, finished

#[derive(Clone, Default)]
pub(crate) struct Hub(Arc<Subscribers>);

#[derive(Default)]
struct Subscribers {
    queues: Mutex<Vec<Weak<Queue>>>,
    fast_metrics: AtomicBool,
}

impl Drop for Subscribers {
    fn drop(&mut self) {
        for queue in self
            .queues
            .get_mut()
            .unwrap()
            .iter()
            .filter_map(Weak::upgrade)
        {
            queue.state.lock().unwrap().closed = true;
            queue.ready.notify_one();
        }
    }
}

impl Hub {
    pub(crate) fn subscribe(&self) -> EventReceiver {
        let queue = Arc::new(Queue::default());
        let mut subscribers = self.0.queues.lock().unwrap();
        subscribers.retain(|entry| entry.strong_count() != 0);
        subscribers.push(Arc::downgrade(&queue));
        EventReceiver {
            queue,
            prefer_gap: true,
        }
    }

    pub(crate) fn set_fast_metrics(&self, fast: bool) {
        self.0.fast_metrics.store(fast, Ordering::Relaxed);
    }

    pub(crate) fn interval(&self) -> Duration {
        if self.0.fast_metrics.load(Ordering::Relaxed) {
            Duration::from_millis(500)
        } else {
            Duration::from_secs(1)
        }
    }

    pub(crate) fn has_receivers(&self) -> bool {
        self.0
            .queues
            .lock()
            .unwrap()
            .iter()
            .any(|entry| entry.strong_count() != 0)
    }

    fn queues(&self) -> Vec<Arc<Queue>> {
        self.0
            .queues
            .lock()
            .unwrap()
            .iter()
            .filter_map(Weak::upgrade)
            .collect()
    }

    pub(crate) fn start(&self, event: Event) -> Vec<RequestSlot> {
        let mut slots = Vec::new();
        for queue in self.queues() {
            let mut state = queue.state.lock().unwrap();
            if state.lifecycle + REQUEST_SLOTS <= LIFECYCLE_CAPACITY {
                state.lifecycle += REQUEST_SLOTS;
                state.events.push_back((true, event.clone()));
                slots.push(RequestSlot {
                    queue: Arc::downgrade(&queue),
                    finished: false,
                });
            } else {
                state.skipped_requests = state.skipped_requests.saturating_add(1);
            }
            queue.ready.notify_one();
        }
        slots
    }

    pub(crate) fn error(&self, event: Event) {
        for queue in self.queues() {
            let mut state = queue.state.lock().unwrap();
            if state.lifecycle < LIFECYCLE_CAPACITY {
                state.lifecycle += 1;
                state.events.push_back((true, event.clone()));
            } else {
                state.skipped_events = state.skipped_events.saturating_add(1);
            }
            queue.ready.notify_one();
        }
    }
}

#[derive(Default)]
struct Queue {
    state: Mutex<State>,
    ready: Notify,
}

#[derive(Default)]
struct State {
    events: VecDeque<(bool, Event)>,
    lifecycle: usize,
    progress: usize,
    skipped_events: u64,
    skipped_requests: u64,
    closed: bool,
}

/// A subscription to the proxy event stream. When optional events or new
/// requests are skipped under pressure, the receiver emits an `event_gap`.
pub struct EventReceiver {
    queue: Arc<Queue>,
    prefer_gap: bool,
}

impl EventReceiver {
    pub fn try_recv(&mut self) -> Result<Event, TryRecvError> {
        let mut state = self.queue.state.lock().unwrap();
        if (self.prefer_gap || state.events.is_empty())
            && (state.skipped_events != 0 || state.skipped_requests != 0)
        {
            self.prefer_gap = false;
            let events = std::mem::take(&mut state.skipped_events);
            let requests = std::mem::take(&mut state.skipped_requests);
            return Ok(event_gap(events, requests));
        }
        if let Some((protected, event)) = state.events.pop_front() {
            self.prefer_gap = true;
            if protected {
                state.lifecycle -= 1;
            } else {
                state.progress -= 1;
            }
            return Ok(event);
        }
        Err(if state.closed {
            TryRecvError::Closed
        } else {
            TryRecvError::Empty
        })
    }

    pub async fn recv(&mut self) -> Result<Event, RecvError> {
        loop {
            match self.try_recv() {
                Ok(event) => return Ok(event),
                Err(TryRecvError::Closed) => return Err(RecvError::Closed),
                Err(TryRecvError::Empty) => self.queue.ready.notified().await,
                Err(TryRecvError::Lagged(_)) => unreachable!("gaps are events"),
            }
        }
    }
}

pub(crate) struct RequestSlot {
    queue: Weak<Queue>,
    finished: bool,
}

impl RequestSlot {
    pub(crate) fn progress(&self, event: &Event) {
        if let Some(queue) = self.queue.upgrade() {
            let mut state = queue.state.lock().unwrap();
            if state.progress < PROGRESS_CAPACITY {
                state.progress += 1;
                state.events.push_back((false, event.clone()));
            } else {
                state.skipped_events = state.skipped_events.saturating_add(1);
            }
            queue.ready.notify_one();
        }
    }

    pub(crate) fn finish(&mut self, error: Option<&Event>, event: &Event) {
        self.finished = true;
        if let Some(queue) = self.queue.upgrade() {
            let mut state = queue.state.lock().unwrap();
            if let Some(error) = error {
                state.events.push_back((true, error.clone()));
            } else {
                state.lifecycle -= 1;
            }
            state.events.push_back((true, event.clone()));
            queue.ready.notify_one();
        }
    }
}

impl Drop for RequestSlot {
    fn drop(&mut self) {
        if !self.finished
            && let Some(queue) = self.queue.upgrade()
        {
            queue.state.lock().unwrap().lifecycle -= REQUEST_SLOTS - 1;
        }
    }
}
