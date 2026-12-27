//! Changes to app launches for the UI. All readers share one bounded history.
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, Instant};

use crate::{ExitReason, life::AppPhase};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppStatus {
    pub phase: AppPhase,
    /// Present only while stopped.
    pub reason: Option<ExitReason>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppEvent {
    Changed {
        launch: u64,
        status: AppStatus,
    },
    /// Changes were lost. Read [all statuses](crate::Broker::app_statuses) again.
    Resync,
}

const CAPACITY: usize = 1024;

#[derive(Default)]
struct History {
    next: u64,
    changes: VecDeque<AppEvent>,
    closed: bool,
}

#[derive(Default)]
pub(crate) struct EventLog {
    history: Mutex<History>,
    ready: Condvar,
}

impl EventLog {
    pub fn subscribe(self: &Arc<Self>) -> AppEvents {
        AppEvents {
            log: self.clone(),
            cursor: self.history.lock().unwrap().next,
        }
    }

    pub fn changed(&self, launch: u64, status: AppStatus) {
        let mut h = self.history.lock().unwrap();
        if h.changes.len() == CAPACITY {
            h.changes.pop_front();
        }
        h.changes.push_back(AppEvent::Changed { launch, status });
        h.next += 1;
        self.ready.notify_all();
    }

    pub fn close(&self) {
        self.history.lock().unwrap().closed = true;
        self.ready.notify_all();
    }
}

/// A subscription to changes since [`Broker::events`](crate::Broker::events).
/// Each receiver advances independently. A slow reader skips to the present on overflow.
pub struct AppEvents {
    log: Arc<EventLog>,
    cursor: u64,
}

impl AppEvents {
    pub fn recv(&mut self) -> Result<AppEvent, mpsc::RecvError> {
        self.read(None).map_err(|_| mpsc::RecvError)
    }

    pub fn recv_timeout(&mut self, timeout: Duration) -> Result<AppEvent, mpsc::RecvTimeoutError> {
        self.read(Some(timeout))
    }

    pub fn try_recv(&mut self) -> Result<AppEvent, mpsc::TryRecvError> {
        self.read(Some(Duration::ZERO)).map_err(|e| match e {
            mpsc::RecvTimeoutError::Disconnected => mpsc::TryRecvError::Disconnected,
            mpsc::RecvTimeoutError::Timeout => mpsc::TryRecvError::Empty,
        })
    }

    fn read(&mut self, timeout: Option<Duration>) -> Result<AppEvent, mpsc::RecvTimeoutError> {
        let start = Instant::now();
        let mut h = self.log.history.lock().unwrap();
        while self.cursor == h.next {
            if h.closed {
                return Err(mpsc::RecvTimeoutError::Disconnected);
            }
            h = if let Some(timeout) = timeout {
                let left = timeout.saturating_sub(start.elapsed());
                if left.is_zero() {
                    return Err(mpsc::RecvTimeoutError::Timeout);
                }
                self.log.ready.wait_timeout(h, left).unwrap().0
            } else {
                self.log.ready.wait(h).unwrap()
            };
        }
        let behind = (h.next - self.cursor) as usize;
        if behind > h.changes.len() {
            self.cursor = h.next;
            return Ok(AppEvent::Resync);
        }
        self.cursor += 1;
        Ok(h.changes[h.changes.len() - behind])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_reader_more_than_1024_changes_behind_needs_a_snapshot() {
        let log = Arc::new(EventLog::default());
        let status = AppStatus {
            phase: AppPhase::Running,
            reason: None,
        };
        let mut slow = log.subscribe();
        log.changed(0, status);
        let mut current = log.subscribe();
        for launch in 1..=1024 {
            log.changed(launch, status);
        }
        assert_eq!(slow.try_recv(), Ok(AppEvent::Resync));
        assert_eq!(slow.try_recv(), Err(mpsc::TryRecvError::Empty));
        for launch in 1..=1024 {
            assert_eq!(current.recv(), Ok(AppEvent::Changed { launch, status }));
        }
        log.changed(1025, status);
        log.close();
        for reader in [&mut slow, &mut current] {
            assert_eq!(
                reader.recv(),
                Ok(AppEvent::Changed {
                    launch: 1025,
                    status
                })
            );
            assert_eq!(reader.recv(), Err(mpsc::RecvError));
        }
    }
}
