//! Generic single-slot latest-wins mailbox for background AI and preview workers.

use std::sync::{Condvar, Mutex};
use std::time::Duration;

struct SlotState<T> {
    pending: Option<T>,
    closed: bool,
}

impl<T> Default for SlotState<T> {
    fn default() -> Self {
        Self {
            pending: None,
            closed: false,
        }
    }
}

/// Thread-safe latest-wins single-item mailbox.
/// Posting a new item overwrites any unconsumed older item so stalled workers
/// always skip intermediate requests and compute the freshest one.
pub struct LatestSlot<T> {
    state: Mutex<SlotState<T>>,
    cv: Condvar,
}

impl<T> LatestSlot<T> {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(SlotState::default()),
            cv: Condvar::new(),
        }
    }

    pub fn post(&self, item: T) {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !g.closed {
            g.pending = Some(item);
            self.cv.notify_one();
        }
    }

    pub fn take_blocking(&self) -> Option<T> {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(item) = g.pending.take() {
                return Some(item);
            }
            if g.closed {
                return None;
            }
            g = self.cv.wait(g).unwrap_or_else(|e| e.into_inner());
        }
    }

    pub fn try_take(&self) -> Option<T> {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        g.pending.take()
    }

    pub fn has_pending(&self) -> bool {
        let g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        g.pending.is_some()
    }

    /// Waits up to `timeout` for an item.
    /// Returns `None` if the slot was closed, `Some(Some(item))` if an item
    /// arrived, or `Some(None)` if the timeout elapsed while still open.
    pub fn take_blocking_timeout(&self, timeout: Duration) -> Option<Option<T>> {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(item) = g.pending.take() {
            return Some(Some(item));
        }
        if g.closed {
            return None;
        }
        let (ng, _) = self
            .cv
            .wait_timeout(g, timeout)
            .unwrap_or_else(|e| e.into_inner());
        g = ng;
        if let Some(item) = g.pending.take() {
            Some(Some(item))
        } else if g.closed {
            None
        } else {
            Some(None)
        }
    }

    pub fn clear(&self) {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        g.pending = None;
    }

    pub fn close(&self) {
        let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        g.closed = true;
        g.pending = None;
        self.cv.notify_all();
    }
}

impl<T> Default for LatestSlot<T> {
    fn default() -> Self {
        Self::new()
    }
}
