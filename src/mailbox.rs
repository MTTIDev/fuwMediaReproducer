//! Generic single-slot latest-wins mailbox for background AI and preview workers.

use std::sync::{Condvar, Mutex};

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
