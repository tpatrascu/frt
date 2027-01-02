//! Whether a message is a reason to start a store that has ended.

use frt_sync::message::{Have, Message};

/// Whether a message can contain something that a store with this last [`Have`] does not know, or
/// ask for something. In case of doubt, it does.
///
/// A home that only [asks](Have::asks) who has its changes needs no store: the last [`Have`] is the
/// answer.
///
/// Nothing is verified here. A member can always start a store, and [`crate::links`] limits how
/// often.
pub fn is_news(last: &Have, message: &Message) -> bool {
    match message {
        Message::Have(have) => is_different(last, have),
        Message::Entries(entries) => entries.batches.iter().any(|batch| {
            batch.term != last.term || batch.last_number().is_none_or(|n| n > last.log_number)
        }),
        Message::Changes(changes) => changes.envelopes.iter().any(|envelope| {
            let end = envelope.number.saturating_add(u64::from(envelope.count));
            end.saturating_sub(1) > last.seen.get(&envelope.from).copied().unwrap_or(0)
        }),
        Message::Contacts(contacts) => contacts.contacts.iter().any(|contact| {
            contact.number > last.contacts.get(&contact.device()).copied().unwrap_or(0)
        }),
        Message::Cards(cards) => cards
            .cards
            .iter()
            .any(|card| card.number > last.cards.get(&card.person).copied().unwrap_or(0)),
        Message::KeyWrap(_)
        | Message::JoinRequest(_)
        | Message::JoinResponse(_)
        | Message::RemovedNotice(_)
        | Message::SnapshotRequest(_)
        | Message::SnapshotPart(_)
        | Message::Preview(_)
        | Message::LeaveRequest(_) => true,
    }
}

/// Whether two devices do not have the same. The hash of the rows is compared too, because the
/// store has to notice if only that is different.
///
/// The tag says nothing: a device uses the one that its partner knows, and the epoch is there
/// anyway. Neither does the checkpoint: it only proves the log, which is compared itself. And the time
/// is different in each message.
fn is_different(one: &Have, other: &Have) -> bool {
    let Have {
        space_tag: _,
        term,
        epoch,
        said_ms: _,
        log_number,
        log_hash,
        row_hash,
        checkpoint: _,
        seen,
        contacts,
        cards,
        asks: _,
    } = one;
    (term, epoch, log_number, log_hash)
        != (
            &other.term,
            &other.epoch,
            &other.log_number,
            &other.log_hash,
        )
        || (row_hash, seen) != (&other.row_hash, &other.seen)
        || (contacts, cards) != (&other.contacts, &other.cards)
}
