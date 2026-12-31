//! Copies of spaces for devices that join.
//!
//! Writing one takes as long as reading the space, so it has a thread of its own. The thread begins
//! with the first request and ends when it has had nothing to do for a while.

use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::thread::JoinHandle;
use std::time::Duration;

use frt_sync::crypto::DeviceKey;
use frt_sync::exchange::Outgoing;
use frt_sync::message::{Message, Preview, SnapshotRequest, WireMessage};
use frt_sync::snapshot::{Answer, SnapshotDonor};

use crate::outside::PART_MS;
use crate::sync::{Delivered, Exchange, SyncEvent};

/// Requests that wait. A device sends the next one only after an answer.
const MAX_REQUESTS: usize = 8;
/// Devices that wait until another one has its copy.
const MAX_WAITING: usize = 64;
/// Whoever waits asks again and again. After so long without a word, it is gone.
const GONE_MS: u64 = 3 * PART_MS;
/// How often the thread looks whether the last copy is too old.
const LOOK: Duration = Duration::from_secs(60);

struct Request {
    space: u64,
    device: DeviceKey,
    wanted: Wanted,
    _open: Open,
}

pub(crate) enum Wanted {
    Part(SnapshotRequest),
    /// How much there is, for somebody who may join.
    Preview {
        members: u32,
    },
}

/// Until it is dropped, the exchange is not quiet.
pub(crate) struct Open(Weak<Exchange>);

impl Open {
    pub(crate) fn new(sync: &Arc<Exchange>) -> Self {
        sync.work_begins();
        Self(Arc::downgrade(sync))
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        if let Some(sync) = self.0.upgrade() {
            sync.work_ends();
        }
    }
}

/// A request that comes too early, because there is only one copy at a time.
struct Waiting {
    space: u64,
    device: DeviceKey,
    request: SnapshotRequest,
    asked_ms: u64,
}

struct Donor {
    donor: SnapshotDonor,
    /// In the order in which they came.
    waiting: VecDeque<Waiting>,
}

type Thread = (SyncSender<Request>, JoinHandle<()>);

pub(crate) struct Copies {
    donor: Arc<Mutex<Donor>>,
    /// `Err` once the store closes.
    thread: Mutex<Result<Option<Thread>, ()>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|err| err.into_inner())
}

impl Copies {
    pub(crate) fn new(donor: SnapshotDonor) -> Self {
        let waiting = VecDeque::new();
        Self {
            donor: Arc::new(Mutex::new(Donor { donor, waiting })),
            thread: Mutex::new(Ok(None)),
        }
    }

    /// `device` has signed the request. The donor checks before each part whether it is a member. For
    /// a preview, somebody has checked its invitation.
    pub(crate) fn ask(
        &self,
        sync: &Arc<Exchange>,
        space: u64,
        device: DeviceKey,
        wanted: Wanted,
    ) -> Delivered {
        let mut thread = lock(&self.thread);
        let Ok(thread) = &mut *thread else {
            return Delivered::Busy;
        };
        let mut request = Request {
            space,
            device,
            wanted,
            _open: Open::new(sync),
        };
        if let Some((requests, _)) = thread {
            match requests.try_send(request) {
                Ok(()) => return Delivered::Taken,
                Err(TrySendError::Full(_)) => return Delivered::Busy,
                // It has just ended.
                Err(TrySendError::Disconnected(back)) => request = back,
            }
        }
        let (sender, requests) = sync_channel(MAX_REQUESTS);
        let _ = sender.try_send(request);
        let (donor, sync) = (Arc::clone(&self.donor), Arc::downgrade(sync));
        let begun = std::thread::Builder::new()
            .name("frt-copies".into())
            .spawn(move || {
                let give = |request| match sync.upgrade() {
                    Some(sync) => give(&sync, &mut lock(&donor), request),
                    None => false,
                };
                work(&requests, give);
            });
        match begun {
            Ok(begun) => {
                *thread = Some((sender, begun));
                Delivered::Taken
            }
            Err(_) => Delivered::Busy,
        }
    }

    /// Finish the current answer and delete the copy.
    pub(crate) fn close(&self) {
        let thread = std::mem::replace(&mut *lock(&self.thread), Err(()));
        if let Ok(Some((requests, thread))) = thread {
            drop(requests);
            let _ = thread.join();
        }
        let _ = lock(&self.donor).donor.close();
    }
}

/// Until `give` has nothing more to do, or the store closes. Without a request, it only looks after
/// the last copy.
fn work(requests: &Receiver<Request>, give: impl Fn(Option<Request>) -> bool) {
    loop {
        let request = match requests.recv_timeout(LOOK) {
            Ok(request) => Some(request),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        let waits = request.is_none();
        if !give(request) && waits {
            return;
        }
    }
}

/// Returns whether there is a copy that somebody can still ask for.
fn give(sync: &Arc<Exchange>, copies: &mut Donor, request: Option<Request>) -> bool {
    // Also while it answers those that wait.
    let _open = Open::new(sync);
    let now_ms = sync.unix_ms();
    match request {
        None => drop(copies.donor.expire(now_ms)),
        Some(Request {
            space,
            device,
            wanted: Wanted::Preview { members },
            ..
        }) => match sync.own().count_rows(space) {
            Ok(rows) => {
                let preview = Preview {
                    space,
                    members,
                    rows,
                };
                sync.answer(space, device, Message::Preview(preview));
            }
            Err(err) => sync.has_failed(space, &err),
        },
        Some(Request {
            space,
            device,
            wanted: Wanted::Part(request),
            ..
        }) => copies.give_part(
            sync,
            Waiting {
                space,
                device,
                request,
                asked_ms: now_ms,
            },
            now_ms,
        ),
    }
    // The copy can be gone now. The others would ask again only after a while.
    while copies.donor.serves().is_none()
        && let Some(next) = copies.waiting.pop_front()
    {
        if now_ms.saturating_sub(next.asked_ms) < GONE_MS {
            copies.give_part(sync, next, now_ms);
        }
    }
    copies.donor.serves().is_some()
}

impl Donor {
    fn give_part(&mut self, sync: &Arc<Exchange>, asked: Waiting, now_ms: u64) {
        let (space, device) = (asked.space, asked.device);
        let answer = (sync.own()).give_copy(&mut self.donor, space, device, &asked.request, now_ms);
        let is_same = |other: &Waiting| (other.space, other.device) == (space, device);
        let place = self.waiting.iter().position(is_same);
        let is_busy = matches!(answer, Ok(Answer::NotNow))
            && (self.donor.serves()).is_some_and(|serves| serves != (space, device));
        if is_busy {
            match place {
                // It keeps its place.
                Some(place) => self.waiting[place] = asked,
                None if self.waiting.len() < MAX_WAITING => self.waiting.push_back(asked),
                None => {}
            }
            return;
        }
        if let Some(place) = place {
            self.waiting.remove(place);
        }
        match answer {
            Ok(Answer::Part(part)) => {
                let secret = sync.own().identity().secret();
                let message = WireMessage::sign(secret, Message::SnapshotPart(part));
                let to = device;
                sync.send(space, vec![Outgoing { to, message }]);
            }
            Ok(Answer::NotAMember) => sync.answer_stranger(space, device),
            // The device asks again.
            Ok(Answer::Done | Answer::NotNow) => {}
            Err(err) => sync.event(SyncEvent::Failed {
                space,
                reason: err.to_string(),
            }),
        }
    }
}
