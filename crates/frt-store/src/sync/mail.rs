//! The mailbox of a space, as far as the store knows it, see [`frt_sync::mail`].
//!
//! The sync service asks for pieces and brings pieces. Those wait in the same queue as messages of
//! other devices, because a session can only do one thing after the other. Everything that the
//! service hears about a space was saved before.

use frt_sync::mail::{FromMail, MailStock, MailTaken, ToMail};

use super::*;

/// What the sync service was told about a space.
#[derive(Default)]
pub(super) struct Mail {
    /// The name by which the server knows it, as the service has said.
    at: Option<SpaceTag>,
    told: Option<MailStock>,
    /// Something has changed that the service has not heard of.
    pub(super) due: Option<u64>,
}

impl Mail {
    /// Whether own changes are a reason to look again.
    pub(super) fn has_server(&self) -> bool {
        self.told.is_some()
    }
}

/// Who may use the mailbox of a space from now on. The broker signs it, if the person of this device
/// has entered the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WantedList {
    pub id: u32,
    pub server: frt_sync::server::Server,
    pub tag: SpaceTag,
    pub replaces: Option<SpaceTag>,
    /// Empty if nobody needs the server anymore.
    pub connections: Vec<ConnectionKey>,
}

impl Exchange {
    /// What the sync service says about the mailbox of a space.
    pub(crate) fn mail(self: &Arc<Self>, space: u64, bytes: &[u8]) -> Delivered {
        let Ok(said) = FromMail::decode(bytes) else {
            return Delivered::Refused;
        };
        let mut shared = lock(&self.shared);
        if !shared.spaces.contains_key(&space) {
            return Delivered::Refused;
        }
        match said {
            FromMail::Take { id, tag, bytes } => {
                let size = bytes.len();
                if !shared.has_room(size) {
                    return Delivered::Busy;
                }
                shared.waiting_bytes += size;
                let piece = Waiting::Mail { id, tag, bytes };
                shared.waiting.push_back((space, piece, size));
                drop(shared);
                self.job(|sync| sync.take());
            }
            said => {
                drop(shared);
                self.job(move |sync| sync.on_mail(space, said));
            }
        }
        Delivered::Taken
    }

    /// The answer of the broker to [`SyncEvent::ListWanted`]. `None` if it cannot sign.
    pub(crate) fn list_signed(&self, space: u64, id: u32, list: Option<Vec<u8>>) {
        self.say_mail(space, ToMail::List { id, list });
    }

    pub(super) fn say_mail(&self, space: u64, said: ToMail) {
        let said = Box::new(said);
        self.event(SyncEvent::Mail { space, said });
    }

    fn on_mail(self: &Arc<Self>, space: u64, said: FromMail) {
        let working = &mut *lock(&self.working);
        match said {
            FromMail::At { tag } => {
                if let Some(space) = working.spaces.get_mut(&space) {
                    (space.mail.at, space.mail.told) = (Some(tag), None);
                }
                self.tell_mail(working, space);
            }
            FromMail::Load { id, what, after } => {
                let at = working.spaces.get(&space).and_then(|space| space.mail.at);
                let piece = at.and_then(|at| {
                    self.attempt(working, space, &mut |session, tx| {
                        session.mail_piece(tx, at, what, after)
                    })
                });
                self.say_mail(
                    space,
                    ToMail::Piece {
                        id,
                        piece: piece.flatten(),
                    },
                );
            }
            FromMail::Sign {
                id,
                tag,
                replaces,
                is_empty,
            } => {
                let wanted = self.attempt(working, space, &mut |session, tx| {
                    let Some(record) = tx.mail()? else {
                        return Ok(None);
                    };
                    let connections = match is_empty {
                        true => Vec::new(),
                        false => session.mail_members(tx)?,
                    };
                    Ok(Some(WantedList {
                        id,
                        server: record.server,
                        tag,
                        replaces,
                        connections,
                    }))
                });
                match wanted.flatten() {
                    Some(list) => {
                        let list = Box::new(list);
                        self.event(SyncEvent::ListWanted { space, list });
                    }
                    None => self.say_mail(space, ToMail::List { id, list: None }),
                }
            }
            FromMail::Remember { memory } => {
                self.attempt(working, space, &mut |session, tx| {
                    session.remember_mail(tx, memory.clone())
                });
            }
            FromMail::Forget => {
                self.attempt(working, space, &mut |session, tx| session.forget_mail(tx));
                self.tell_mail(working, space);
                // The host still believes that there is a server.
                self.has_changed(working, space);
            }
            FromMail::Take { .. } => unreachable!("it waits in the queue"),
        }
        self.wake_later(working);
    }

    /// Returns what is left to do of a piece.
    pub(super) fn take_mail(
        self: &Arc<Self>,
        working: &mut Working,
        space: u64,
        id: u32,
        tag: SpaceTag,
        bytes: &[u8],
    ) -> Option<Box<Work>> {
        let taken = self.attempt(working, space, &mut |session, tx| {
            session.take_mail(tx, tag, bytes)
        });
        let later = match taken {
            Some(MailTaken::More(work)) => return Some(work),
            Some(MailTaken::Done(messages)) => {
                self.finished(working, space, messages);
                false
            }
            Some(MailTaken::Later) | None => true,
        };
        self.say_mail(space, ToMail::Taken { id, later });
        if !later {
            self.delete_if_removed(working, space);
        }
        None
    }

    /// Something was saved. The service hears of it soon, and of what follows at once.
    pub(super) fn mail_changes(&self, working: &mut Working, space: u64) {
        let soon = self.now_ms() + TELL_MS;
        if let Some(space) = working.spaces.get_mut(&space) {
            space.mail.due.get_or_insert(soon);
        }
    }

    /// Tell the service what there is, if that is different.
    pub(super) fn tell_mail(&self, working: &mut Working, number: u64) {
        let now_secs = self.unix_ms() / 1_000;
        let Some(at) = (working.spaces.get_mut(&number)).map(|space| {
            space.mail.due = None;
            space.mail.at
        }) else {
            return;
        };
        let stock = self.with(working, number, &mut |session, tx| {
            session.mail_stock(tx, at, now_secs)
        });
        let stock = match stock {
            Ok(stock) => stock,
            // Nothing is exchanged anymore, also not through the server.
            Err(Error::Stop(_)) => None,
            Err(err) => return self.failed(working, number, &err),
        };
        let Some(space) = working.spaces.get_mut(&number) else {
            return;
        };
        if stock == space.mail.told {
            return;
        }
        space.mail.told.clone_from(&stock);
        let said = stock.map_or(ToMail::Nothing, |stock| ToMail::Stock(Box::new(stock)));
        self.say_mail(number, said);
    }

    /// The service is new, and knows nothing.
    pub(super) fn mail_anew(&self, working: &mut Working) {
        let spaces: Vec<_> = working.spaces.keys().copied().collect();
        for number in spaces {
            if let Some(space) = working.spaces.get_mut(&number) {
                space.mail = Mail::default();
            }
            self.tell_mail(working, number);
        }
    }
}
