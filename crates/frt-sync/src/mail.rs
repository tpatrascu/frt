//! What a device puts into the mailbox of a space, and what it takes from there.
//!
//! The mailbox is on a server that keeps numbered bytes and can read none of them. The sync service
//! talks to it, and it cannot read them either. So the store says which [streams](What) there could
//! be and up to which number it has them ([`MailStock`]), seals a piece when it is asked for one
//! ([`Session::mail_piece`]), and checks what comes ([`Session::take_mail`]). When something is
//! sent, and what the server has already, is not decided here.
//!
//! Each piece is encrypted once more as a whole, with a key that follows from the one of the epoch. An
//! envelope and a batch of the home are encrypted anyway, but say who has made them, and contacts and
//! names are not encrypted at all.
//!
//! **The server is nobody.** What it brings has to be signed by whoever has made it, as if a member had
//! passed it on. If something is wrong with it, that counts against no member.

use std::collections::BTreeMap;

use blake3::Hasher;

use crate::carry::lacking;
use crate::change::{Malformed, Reader, Writer};
use crate::contact::Contact;
use crate::crypto::{
    ConnectionKey, CryptoError, DeviceKey, EpochKey, Nonce, PersonKey, SpaceTag, aead_open,
    aead_seal_with_nonce,
};
use crate::errors::{Error, Result};
use crate::exchange::{Handled, Outgoing, Session};
use crate::governance::SpaceMembers;
use crate::message::{Cards, Changes, Contacts, MAX_MESSAGE_BYTES, Message};
use crate::server::{MAX_COPIES, MAX_SIGNERS, Server, SignerKey};
use crate::tx::{EpochRecord, Hash, Limit, MailRecord, Meta, Records, Tx};

const DOMAIN_MAIL_KEY: &str = "frt v1 mail key";
const DOMAIN_MAIL_NONCE: &str = "frt v1 mail nonce";
/// What the names of the streams are made from.
const DOMAIN_MAIL_NAMES: &str = "frt v1 mail names";
const DOMAIN_MAIL_MEMBERS: &str = "frt v1 mail members";

const NONCE_BYTES: usize = 24;
const SEAL_BYTES: usize = NONCE_BYTES + 16;

/// A mailbox that is new gets at most so many entries of the log. Whoever lacks more needs another
/// device.
pub const MAX_FIRST_ENTRIES: u64 = 10_000;
/// So many names of the space are tried at most, for a device that was away for long.
const MAX_TAGS: usize = 8;
/// The most bytes that the sync service can have remembered.
pub const MAX_MEMORY_BYTES: usize = 1024 * 1024;
/// So long, a device tries to tell the others through a server that was removed. After that, the
/// server has deleted everything by itself.
pub const LEAVING_SECS: u64 = 30 * 24 * 60 * 60;

/// For so many hours after it has joined, a device leaves it to others to tell a server about the space. It
/// cannot know under which name the server has it, and what the devices that are off still need from there.
pub const LATE_HOURS: u64 = 24;
/// One message between store and sync service is never longer.
pub const MAX_MAIL_BYTES: usize = MAX_MESSAGE_BYTES + 1024;

/// What a stream contains. The sync service turns it into a name that says nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum What {
    /// The log of this term, as the home has signed it. Numbered by the last entry of each piece.
    Log(u64),
    /// Changes of this device that are not in the log yet. Numbered by the last one of each piece.
    Changes(DeviceKey),
    /// Where this device can be reached. Only the newest one counts.
    Contact(DeviceKey),
    /// What this person wants to be called. Only the newest one counts.
    Card(PersonKey),
    /// The key of the next epoch, for whoever has this connection. Numbered by its epoch.
    Key(ConnectionKey),
    /// The same for the home, which has not confirmed the removal yet. Numbered by the removal.
    Offer(ConnectionKey),
}

impl What {
    /// Whether the newest piece replaces all others.
    pub fn is_latest(self) -> bool {
        matches!(self, Self::Contact(_) | Self::Card(_))
    }

    /// The only device that may fetch it, if it is not for all.
    pub fn receiver(self) -> Option<ConnectionKey> {
        match self {
            Self::Key(to) | Self::Offer(to) => Some(to),
            _ => None,
        }
    }

    fn write_to(self, out: &mut Writer) {
        let (case, key) = match self {
            Self::Log(term) => {
                out.number(0);
                return out.long(term);
            }
            Self::Changes(key) => (1, key.0),
            Self::Contact(key) => (2, key.0),
            Self::Card(key) => (3, key.0),
            Self::Key(key) => (4, key.0),
            Self::Offer(key) => (5, key.0),
        };
        out.number(case);
        out.bytes(&key);
    }

    fn read_from(input: &mut Reader<'_>) -> std::result::Result<Self, Malformed> {
        Ok(match input.number()? {
            0 => Self::Log(input.long()?),
            1 => Self::Changes(DeviceKey(input.array()?)),
            2 => Self::Contact(DeviceKey(input.array()?)),
            3 => Self::Card(PersonKey(input.array()?)),
            4 => Self::Key(ConnectionKey(input.array()?)),
            5 => Self::Offer(ConnectionKey(input.array()?)),
            other => return Err(Malformed::UnknownCase(other)),
        })
    }
}

/// The name of a stream on the server.
pub type StreamName = [u8; 32];

/// The names of the streams of a space are made from this. Only members have it, so the server cannot
/// try which stream is whose, as it could if they were made from the tag. Nothing can be decrypted with
/// it, so the sync service may have it too.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct NamesKey([u8; 32]);

impl NamesKey {
    /// For the space while the server knows it by the name `tag`.
    pub(crate) fn new(epoch: &EpochKey, tag: SpaceTag) -> Self {
        let mut hasher = Hasher::new_derive_key(DOMAIN_MAIL_NAMES);
        hasher.update(epoch.as_bytes());
        hasher.update(&tag.0);
        Self(*hasher.finalize().as_bytes())
    }

    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// It says nothing about what is in the stream or whose it is.
    pub fn name(&self, what: What) -> StreamName {
        let mut out = Writer(Vec::new());
        what.write_to(&mut out);
        *blake3::keyed_hash(&self.0, &out.0).as_bytes()
    }
}

impl std::fmt::Debug for NamesKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("NamesKey")
    }
}

/// Where the server keeps a piece. The encryption is checked together with it, so the server cannot pass
/// off one piece as another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spot {
    pub tag: SpaceTag,
    pub stream: StreamName,
    pub number: u64,
}

impl Spot {
    fn bytes(&self) -> Vec<u8> {
        [&self.tag.0[..], &self.stream, &self.number.to_le_bytes()].concat()
    }
}

/// What this device has of a stream: everything after `after`, up to `last`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Line {
    pub what: What,
    pub after: u64,
    pub last: u64,
    /// This device brings it at once. Everybody else only if nobody has.
    pub is_own: bool,
}

/// The connections that may use the mailbox of a space.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailMembers {
    pub connections: Vec<ConnectionKey>,
    /// So many devices belong here too, and this one does not know their connections yet.
    pub lacks: u32,
}

/// What the sync service has to know about the mailbox of a space.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailStock {
    pub server: Server,
    /// An owner has removed the server. The others still learn that through it.
    pub is_leaving: bool,
    /// Of so many devices of the space, this one does not know the connection. They would lose
    /// their place on the server if this device registered the next name now.
    pub lacks: u32,
    /// The person of this device can say who may use it.
    pub can_sign: bool,
    /// If the server does not know this device, it leaves it to others to change that, for so many hours.
    pub waits_hours: u8,
    /// The space had other names before this device joined, under which others may still look for it.
    pub lacks_names: bool,
    /// Under which names the server may know the space, the newest first. Never empty.
    pub tags: Vec<SpaceTag>,
    /// What `lines` is about, one of `tags`.
    pub at: SpaceTag,
    /// For the streams under the name `at`.
    pub names: NamesKey,
    pub lines: Vec<Line>,
    /// Another one means that the server needs another list: because other devices belong to the space
    /// now, one of them has another connection, or another key signs.
    pub members: Hash,
    /// As the sync service has given it.
    pub memory: Vec<u8>,
}

/// What a store says about a mailbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToMail {
    /// Replaces the last one.
    Stock(Box<MailStock>),
    /// The space has no mailbox.
    Nothing,
    /// The answer to [`FromMail::Load`]: the number and the bytes. `None` if there is nothing more.
    Piece {
        id: u32,
        piece: Option<(u64, Vec<u8>)>,
    },
    /// The answer to [`FromMail::Take`]. What was good is saved now, and the rest will never be. With
    /// `later`, this is not decided yet.
    Taken { id: u32, later: bool },
    /// The answer to [`FromMail::Sign`]. `None` if the person of this device cannot sign.
    List { id: u32, list: Option<Vec<u8>> },
}

/// What the sync service asks a store about a mailbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FromMail {
    /// The server knows the space by this name, so the stock should be about it.
    At {
        tag: SpaceTag,
    },
    /// The next piece of a stream.
    Load {
        id: u32,
        what: What,
        after: u64,
        /// Of the log, nothing after this number.
        up_to: u64,
    },
    /// A piece that the server has kept there.
    Take {
        id: u32,
        spot: Spot,
        bytes: Vec<u8>,
    },
    /// Who may use the mailbox, signed for the server. With `is_empty` nobody, so it deletes all.
    Sign {
        id: u32,
        tag: SpaceTag,
        replaces: Option<SpaceTag>,
        is_empty: bool,
        /// The server has had a list with this number, so that of the next one has to be higher.
        above: u64,
    },
    Remember {
        memory: Vec<u8>,
    },
    /// Everybody knows that the server was removed.
    Forget,
}

impl ToMail {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Writer(Vec::new());
        match self {
            Self::Stock(stock) => {
                out.number(0);
                stock.server.write_to(&mut out);
                out.byte(u8::from(stock.is_leaving));
                out.length(stock.lacks as usize);
                out.byte(u8::from(stock.can_sign));
                out.byte(stock.waits_hours);
                out.byte(u8::from(stock.lacks_names));
                out.length(stock.tags.len());
                stock.tags.iter().for_each(|tag| out.bytes(&tag.0));
                out.bytes(&stock.at.0);
                out.bytes(&stock.names.0);
                out.length(stock.lines.len());
                for line in &stock.lines {
                    line.what.write_to(&mut out);
                    out.long(line.after);
                    out.long(line.last);
                    out.byte(u8::from(line.is_own));
                }
                out.bytes(&stock.members.0);
                out.blob(&stock.memory);
            }
            Self::Nothing => out.number(1),
            Self::Piece { id, piece } => {
                out.number(2);
                out.length(*id as usize);
                out.byte(u8::from(piece.is_some()));
                if let Some((number, bytes)) = piece {
                    out.long(*number);
                    out.blob(bytes);
                }
            }
            Self::Taken { id, later } => {
                out.number(3);
                out.length(*id as usize);
                out.byte(u8::from(*later));
            }
            Self::List { id, list } => {
                out.number(4);
                out.length(*id as usize);
                out.byte(u8::from(list.is_some()));
                if let Some(list) = list {
                    out.blob(list);
                }
            }
        }
        out.0
    }

    pub fn decode(bytes: &[u8]) -> std::result::Result<Self, Malformed> {
        if bytes.len() > MAX_MAIL_BYTES {
            return Err(Malformed::TooLarge);
        }
        let mut input = Reader(bytes);
        let input = &mut input;
        let said = match input.number()? {
            0 => {
                let server = Server::read_from(input)?;
                let (is_leaving, lacks) = (flag(input)?, input.length()? as u32);
                let can_sign = flag(input)?;
                let waits_hours = input.byte()?;
                let lacks_names = flag(input)?;
                let count = input.length()?;
                let tags = input.list(count, 32, |input| Ok(SpaceTag(input.array()?)))?;
                let at = SpaceTag(input.array()?);
                let names = NamesKey(input.array()?);
                let count = input.length()?;
                let lines = input.list(count, 2 + 8 + 8 + 8 + 1, |input| {
                    Ok(Line {
                        what: What::read_from(input)?,
                        after: input.long()?,
                        last: input.long()?,
                        is_own: flag(input)?,
                    })
                })?;
                if !tags.contains(&at) {
                    return Err(Malformed::WrongCount(tags.len()));
                }
                Self::Stock(Box::new(MailStock {
                    server,
                    is_leaving,
                    lacks,
                    can_sign,
                    waits_hours,
                    lacks_names,
                    tags,
                    at,
                    names,
                    lines,
                    members: Hash(input.array()?),
                    memory: input.blob()?.to_vec(),
                }))
            }
            1 => Self::Nothing,
            2 => Self::Piece {
                id: input.length()? as u32,
                piece: match flag(input)? {
                    true => Some((input.long()?, input.blob()?.to_vec())),
                    false => None,
                },
            },
            3 => Self::Taken {
                id: input.length()? as u32,
                later: flag(input)?,
            },
            4 => Self::List {
                id: input.length()? as u32,
                list: match flag(input)? {
                    true => Some(input.blob()?.to_vec()),
                    false => None,
                },
            },
            other => return Err(Malformed::UnknownCase(other)),
        };
        input.end()?;
        Ok(said)
    }
}

impl FromMail {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Writer(Vec::new());
        match self {
            Self::At { tag } => {
                out.number(0);
                out.bytes(&tag.0);
            }
            Self::Load {
                id,
                what,
                after,
                up_to,
            } => {
                out.number(1);
                out.length(*id as usize);
                what.write_to(&mut out);
                out.long(*after);
                out.long(*up_to);
            }
            Self::Take { id, spot, bytes } => {
                out.number(2);
                out.length(*id as usize);
                out.bytes(&spot.tag.0);
                out.bytes(&spot.stream);
                out.long(spot.number);
                out.blob(bytes);
            }
            Self::Sign {
                id,
                tag,
                replaces,
                is_empty,
                above,
            } => {
                out.number(3);
                out.length(*id as usize);
                out.bytes(&tag.0);
                out.byte(u8::from(replaces.is_some()));
                if let Some(replaces) = replaces {
                    out.bytes(&replaces.0);
                }
                out.byte(u8::from(*is_empty));
                out.long(*above);
            }
            Self::Remember { memory } => {
                out.number(4);
                out.blob(memory);
            }
            Self::Forget => out.number(5),
        }
        out.0
    }

    pub fn decode(bytes: &[u8]) -> std::result::Result<Self, Malformed> {
        if bytes.len() > MAX_MAIL_BYTES {
            return Err(Malformed::TooLarge);
        }
        let mut input = Reader(bytes);
        let input = &mut input;
        let asked = match input.number()? {
            0 => Self::At {
                tag: SpaceTag(input.array()?),
            },
            1 => Self::Load {
                id: input.length()? as u32,
                what: What::read_from(input)?,
                after: input.long()?,
                up_to: input.long()?,
            },
            2 => Self::Take {
                id: input.length()? as u32,
                spot: Spot {
                    tag: SpaceTag(input.array()?),
                    stream: input.array()?,
                    number: input.long()?,
                },
                bytes: input.blob()?.to_vec(),
            },
            3 => Self::Sign {
                id: input.length()? as u32,
                tag: SpaceTag(input.array()?),
                replaces: match flag(input)? {
                    true => Some(SpaceTag(input.array()?)),
                    false => None,
                },
                is_empty: flag(input)?,
                above: input.long()?,
            },
            4 => {
                let memory = input.blob()?;
                if memory.len() > MAX_MEMORY_BYTES {
                    return Err(Malformed::TooLarge);
                }
                Self::Remember {
                    memory: memory.to_vec(),
                }
            }
            5 => Self::Forget,
            other => return Err(Malformed::UnknownCase(other)),
        };
        input.end()?;
        Ok(asked)
    }
}

fn flag(input: &mut Reader<'_>) -> std::result::Result<bool, Malformed> {
    match input.byte()? {
        0 => Ok(false),
        1 => Ok(true),
        other => Err(Malformed::InvalidBool(other)),
    }
}

/// What has become of a piece.
#[derive(Debug)]
pub enum MailTaken {
    /// Everything good in it is saved, and the rest is refused for good.
    Done(Vec<Outgoing>),
    /// It needs more transactions, see [`Session::go_on`]. Then it is done.
    More(Box<crate::exchange::Work>),
    /// Not now. Nothing of it was saved.
    Later,
}

/// The key that signs for the server has to be changed, because other persons are owners now. Somebody
/// with the key of the person makes it into a [`Wish`](crate::decide::Wish::SetSigners).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignersDue {
    pub server: Server,
    /// Somebody has the key who is no longer an owner, so it needs to be another one. Otherwise, owners
    /// only lack a copy of it.
    pub replaces: bool,
    /// Who gets a copy.
    pub owners: Vec<PersonKey>,
    /// Other devices leave it to this one: it is the home, or the reason is a decision of its own.
    pub is_first: bool,
}

/// So many lists can have the same log behind them.
const LISTS_BITS: u32 = 20;

/// The number of the list that a device signs which has the log up to here. The server takes only a higher
/// one than the last. So whoever does not know yet that somebody has come cannot take them off the list
/// again, and no clock has to be right. `above` is the last number, if the server has refused a lower one.
pub fn list_number(log: u64, above: u64) -> u64 {
    let first = log.min(u64::MAX >> (LISTS_BITS + 1)) << LISTS_BITS;
    first.max(above.saturating_add(1))
}

/// Whether whoever signed the list with the first number had more of the log.
pub fn knows_more(number: u64, than: u64) -> bool {
    number >> LISTS_BITS > than >> LISTS_BITS
}

fn mail_key(epoch: &EpochKey) -> EpochKey {
    EpochKey::from_bytes(blake3::derive_key(DOMAIN_MAIL_KEY, epoch.as_bytes()))
}

/// The same contents at the same spot are always the same bytes, so that the server keeps them once,
/// whoever brings them. For that, the nonce is computed from both.
pub(crate) fn seal(
    epoch: &EpochRecord,
    spot: &Spot,
    message: &Message,
) -> std::result::Result<Vec<u8>, CryptoError> {
    let (key, spot, plain) = (mail_key(&epoch.key), spot.bytes(), message.encode());
    let mut hasher = Hasher::new_derive_key(DOMAIN_MAIL_NONCE);
    hasher.update(key.as_bytes());
    // It has always the same length.
    hasher.update(&spot);
    hasher.update(&plain);
    let mut nonce = [0; NONCE_BYTES];
    hasher.finalize_xof().fill(&mut nonce);
    let sealed = aead_seal_with_nonce(&key, Nonce(nonce), &spot, &plain)?;
    let mut all = Vec::with_capacity(SEAL_BYTES + plain.len());
    all.extend_from_slice(&nonce);
    all.extend_from_slice(&sealed);
    Ok(all)
}

/// `None` if nobody with the key of this epoch has made it for this spot.
fn open(epoch: &EpochRecord, spot: &Spot, bytes: &[u8]) -> Option<Message> {
    if bytes.len() > MAX_MESSAGE_BYTES {
        return None;
    }
    let (nonce, sealed) = bytes.split_first_chunk::<NONCE_BYTES>()?;
    let plain = aead_open(&mail_key(&epoch.key), Nonce(*nonce), &spot.bytes(), sealed).ok()?;
    Message::decode(&plain).ok()
}

/// Whether the space had other names before this device joined, under which others may still look for it.
pub(crate) fn lacks_names(epochs: &BTreeMap<u64, EpochRecord>) -> bool {
    let first = epochs.keys().next();
    epochs.len() < MAX_TAGS && first.is_some_and(|&first| first > 1)
}

impl Session {
    /// What the mailbox of this space needs to know. `at` is the name by which the server knows the
    /// space, if that is known. `None` if there is no mailbox.
    ///
    /// Notices here if an owner has entered or removed the server.
    pub fn mail_stock<T: Tx>(
        &mut self,
        tx: &mut T,
        at: Option<SpaceTag>,
        now_secs: u64,
    ) -> Result<Option<MailStock>> {
        let meta = self.member().meta(tx)?;
        let members = self.member().load_members(tx, &meta)?;
        if !members.is_active_device(self.member().device) {
            // The log says that this device was removed. The server does not know it anymore.
            return Ok(None);
        }
        let record = tx.mail()?;
        let new = match (&meta.server, &record) {
            (None, None) => return Ok(None),
            (Some(server), Some(record)) if record.server.is_same(server) => {
                // Only the addresses are others, or it was entered again.
                let same = record.left.is_none() && record.server == *server;
                (!same || record.waits_until == Some(0)).then(|| MailRecord {
                    server: server.clone(),
                    left: None,
                    waits_until: record.waits_until.map(|until| match until {
                        0 => now_secs + LATE_HOURS * 3_600,
                        until => until,
                    }),
                    memory: record.memory.clone(),
                })
            }
            (Some(server), _) => Some(MailRecord {
                server: server.clone(),
                left: None,
                waits_until: None,
                memory: Vec::new(),
            }),
            (None, Some(record)) => match record.left {
                None => Some(MailRecord {
                    left: Some((meta.log_number, now_secs)),
                    ..record.clone()
                }),
                Some((_, since)) if now_secs > since.saturating_add(LEAVING_SECS) => {
                    self.forget_mail(tx)?;
                    return Ok(None);
                }
                Some(_) => None,
            },
        };
        let record = match new {
            Some(new) => {
                let records = Records {
                    mail: Some(Some(new.clone())),
                    ..Records::default()
                };
                tx.write(&[], &records)?;
                new
            }
            None => record.expect("or it is new"),
        };
        let epochs = tx.epochs()?;
        let name = |epoch: &EpochRecord| record.server.name_of(epoch.space_tag);
        let tags: Vec<_> = epochs.values().rev().take(MAX_TAGS).map(name).collect();
        let at = at.filter(|at| tags.contains(at)).or(tags.first().copied());
        let Some(at) = at else {
            return Ok(None);
        };
        let epoch = known_as(&epochs, &record.server, at).expect("it is in tags");
        let lines = self.mail_lines(tx, &meta, &epochs, epoch, record.left)?;
        let contacts = self.contacts(tx, &members)?;
        if !contacts.contains_key(&self.member().device) {
            // The sync service has not said yet by which key others know it. A list that is signed now
            // would not have this device in it, and one without anybody deletes everything.
            return Ok(None);
        }
        let person = members
            .devices
            .get(&self.member().device)
            .map(|me| me.person);
        let can_sign = person.is_some_and(|me| {
            members.is_owner_person(me) && record.server.copies.contains_key(&me)
        });
        // A clock that was wrong then must not make it longer.
        let left = record.waits_until.unwrap_or(0).saturating_sub(now_secs);
        let waits_hours = left.div_ceil(3_600).min(LATE_HOURS) as u8;
        let allowed = self.mail_members(tx)?;
        let needed = digest(record.server.signer(), &allowed.connections);
        Ok(Some(MailStock {
            server: record.server,
            is_leaving: record.left.is_some(),
            lacks: allowed.lacks,
            can_sign,
            waits_hours,
            lacks_names: lacks_names(&epochs),
            tags,
            at,
            names: NamesKey::new(&epoch.key, at),
            lines,
            members: needed,
            memory: record.memory,
        }))
    }

    /// Who may use the mailbox: all active devices.
    pub fn mail_members<T: Tx>(&self, tx: &T) -> Result<MailMembers> {
        let meta = self.member().meta(tx)?;
        let members = self.member().load_members(tx, &meta)?;
        let contacts = self.contacts(tx, &members)?;
        let lacks = (members.devices.keys())
            .filter(|&&it| members.is_active_device(it) && !contacts.contains_key(&it))
            .count() as u32;
        let mut connections: Vec<_> = (contacts.into_values())
            .map(|contact| contact.cert.connection)
            .collect();
        connections.sort_unstable();
        connections.dedup();
        Ok(MailMembers { connections, lacks })
    }

    /// Whether the key that signs for the server has to be changed, and by this device. Only somebody who
    /// has the key can do it. `None` also if an own decision about it still waits for the home.
    ///
    /// Everybody else waits a moment, and by then it is usually done.
    pub fn signers_due<T: Tx>(&self, tx: &T) -> Result<Option<SignersDue>> {
        let meta = self.member().meta(tx)?;
        let me = self.member().device;
        let known = self.member().load_members(tx, &meta)?;
        let expected = self.member().expected_members(tx, &meta)?;
        let Some((replaces, mut owners)) = lacking_signers(&expected) else {
            return Ok(None);
        };
        let person = expected.devices.get(&me).map(|me| me.person);
        let (Some(person), Some(server)) = (person, &expected.server) else {
            return Ok(None);
        };
        let may = expected.is_active_device(me) && expected.is_owner_person(person);
        if !may || !server.copies.contains_key(&person) {
            return Ok(None);
        }
        let room = match replaces {
            true => MAX_COPIES,
            false => MAX_COPIES - server.copies.len(),
        };
        // Whoever makes the new key has to be able to replace it too.
        owners.sort_by_key(|&owner| owner != person);
        owners.truncate(room);
        let is_first = meta.home == me || lacking_signers(&known).is_none();
        Ok(Some(SignersDue {
            server: server.clone(),
            replaces,
            owners,
            is_first,
        }))
    }

    fn mail_lines<T: Tx>(
        &mut self,
        tx: &T,
        meta: &Meta,
        epochs: &BTreeMap<u64, EpochRecord>,
        epoch: &EpochRecord,
        left: Option<(u64, u64)>,
    ) -> Result<Vec<Line>> {
        let me = self.member().device;
        let is_home = meta.home == me;
        let mut lines = Vec::new();

        let end =
            match epochs.contains_key(&epoch.epoch.saturating_add(1)) || epoch.epoch < meta.epoch {
                true => self.epoch_start(tx, meta, epoch.epoch + 1)?,
                false => meta.log_number,
            };
        // What came after the removal of the server is none of its business.
        let end = left.map_or(end, |(number, _)| end.min(number));
        let after =
            (self.epoch_start(tx, meta, epoch.epoch)?).max(end.saturating_sub(MAX_FIRST_ENTRIES));
        // A device that has joined has no entries from before that.
        let first = (tx.log(after + 1, Limit::count(1))?.first()).map(|entry| entry.number);
        if let Some(first) = first.filter(|&first| first <= end) {
            lines.push(Line {
                what: What::Log(meta.term),
                after: first - 1,
                last: end,
                is_own: is_home,
            });
        }

        let members = self.member().load_members(tx, meta)?;
        let contacts = self.contacts(tx, &members)?;
        // Without the key, a device that was off would have to meet another one.
        if epochs.contains_key(&(epoch.epoch + 1)) {
            for (&device, contact) in &contacts {
                if device != me {
                    lines.push(Line {
                        what: What::Key(contact.cert.connection),
                        after: epoch.epoch,
                        last: epoch.epoch + 1,
                        is_own: is_home,
                    });
                }
            }
        }
        if epoch.epoch != meta.epoch || left.is_some() {
            return Ok(lines);
        }

        if !is_home {
            let seen = tx.seen()?;
            let confirmed = |device| seen.get(&device).copied().unwrap_or(0);
            if let Some(home) = contacts.get(&meta.home) {
                let removals = (tx.outbox()?.into_iter()).filter_map(|own| match own.payload {
                    crate::governance::LogPayload::Governance(op) => {
                        op.op.new_tag().map(|_| own.number)
                    }
                    crate::governance::LogPayload::Data(_) => None,
                });
                lines.extend(removals.map(|number| Line {
                    what: What::Offer(home.cert.connection),
                    after: number - 1,
                    last: number,
                    is_own: true,
                }));
            }
            let last = self.own_mail_end(tx, meta, &contacts)?;
            if last > confirmed(me) {
                lines.push(Line {
                    what: What::Changes(me),
                    after: confirmed(me),
                    last,
                    is_own: true,
                });
            }
            let carried = crate::carry::last_numbers(BTreeMap::new(), &tx.carried()?);
            for (author, last) in carried {
                if author != meta.home && author != me && last > confirmed(author) {
                    lines.push(Line {
                        what: What::Changes(author),
                        after: confirmed(author),
                        last,
                        is_own: false,
                    });
                }
            }
        }
        lines.extend(contacts.iter().map(|(&device, contact)| Line {
            what: What::Contact(device),
            after: contact.number - 1,
            last: contact.number,
            is_own: device == me,
        }));
        let person = members.devices.get(&me).map(|me| me.person);
        lines.extend(self.cards(tx)?.into_iter().map(|(of, card)| Line {
            what: What::Card(of),
            after: card.number - 1,
            last: card.number,
            is_own: Some(of) == person,
        }));
        Ok(lines)
    }

    /// The last own change for the mailbox. A removal goes there only if its key can go to the home.
    fn own_mail_end<T: Tx>(
        &self,
        tx: &T,
        meta: &Meta,
        contacts: &BTreeMap<DeviceKey, Contact>,
    ) -> Result<u64> {
        let all = meta.next_number - 1;
        if contacts.contains_key(&meta.home) {
            return Ok(all);
        }
        Ok(self.own_end(tx)?.unwrap_or(all))
    }

    /// The number of the entry that has begun an epoch, 0 for the first one. If this device does not
    /// have the log since then, the entry before its first one.
    fn epoch_start<T: Tx>(&mut self, tx: &T, meta: &Meta, epoch: u64) -> Result<u64> {
        if epoch <= 1 {
            return Ok(0);
        }
        if let Some(&start) = self.epoch_starts.get(&epoch) {
            return Ok(start);
        }
        // The entry that begins an epoch still belongs to the one before.
        let (mut before, mut after) = (0, meta.log_number + 1);
        while after - before > 1 {
            let middle = before + (after - before) / 2;
            let entry = tx.log(middle, Limit::count(1))?.into_iter().next();
            match entry {
                Some(entry) if entry.epoch < epoch => before = entry.number.max(middle),
                _ => after = middle,
            }
        }
        if epoch <= meta.epoch {
            self.epoch_starts.insert(epoch, before);
        }
        Ok(before)
    }

    /// The next piece of a stream after the number `after`, for the mailbox with the name `at`.
    pub fn mail_piece<T: Tx>(
        &self,
        tx: &T,
        at: SpaceTag,
        what: What,
        after: u64,
        up_to: u64,
    ) -> Result<Option<(u64, Vec<u8>)>> {
        let meta = self.member().meta(tx)?;
        let epochs = tx.epochs()?;
        let Some(record) = tx.mail()? else {
            return Ok(None);
        };
        let Some(epoch) = known_as(&epochs, &record.server, at) else {
            return Ok(None);
        };
        // The server has its own name for the space.
        let (name, at) = (at, epoch.space_tag);
        let members = self.member().load_members(tx, &meta)?;
        let is_now = epoch.epoch == meta.epoch;
        let me = self.member().device;
        let piece = match what {
            What::Log(term) if term == meta.term => {
                let end = record.left.map_or(u64::MAX, |(number, _)| number);
                let message = self.entries(tx, at, after, epoch.epoch)?;
                message.and_then(|message| match message {
                    Message::Entries(mut entries) => {
                        // As in `mail_lines`. Whoever signed a batch signed all of it.
                        entries.batches.retain(|batch| {
                            let is_early = batch.last_number().is_some_and(|last| last <= up_to);
                            batch.first_number <= end && is_early
                        });
                        let last = entries.batches.last()?.last_number()?;
                        Some((last, Message::Entries(entries)))
                    }
                    _ => None,
                })
            }
            What::Changes(author) if is_now && author == me && meta.home != me => {
                let contacts = self.contacts(tx, &members)?;
                let end = self.own_mail_end(tx, &meta, &contacts)?;
                // The mailbox can be behind, if the log has confirmed them meanwhile.
                let confirmed = tx.seen()?.get(&me).copied().unwrap_or(0);
                let after = after.max(confirmed);
                match after < end {
                    true => self.changes(tx, &meta, &epochs, after, Some(end))?,
                    false => None,
                }
                .map(|envelope| (envelope.last_number(), changes(at, vec![envelope])))
            }
            What::Changes(author) if is_now && author != me => {
                let carried = tx.carried()?;
                let confirmed = tx.seen()?.get(&author).copied().unwrap_or(0);
                let theirs = BTreeMap::from([(author, after.max(confirmed))]);
                let (envelopes, _) = lacking(tx, &carried, &theirs, |of| of == author, None, None)?;
                (envelopes.last().map(|last| last.last_number()))
                    .map(|number| (number, changes(at, envelopes)))
            }
            What::Contact(device) => {
                let contact = self.contacts(tx, &members)?.remove(&device);
                contact.filter(|new| new.number > after).map(|contact| {
                    let (number, contacts) = (contact.number, vec![contact]);
                    let space_tag = at;
                    (
                        number,
                        Message::Contacts(Contacts {
                            space_tag,
                            contacts,
                        }),
                    )
                })
            }
            What::Card(person) => {
                let card = self.cards(tx)?.remove(&person);
                card.filter(|new| new.number > after).map(|card| {
                    let (number, cards) = (card.number, vec![card]);
                    let space_tag = at;
                    (number, Message::Cards(Cards { space_tag, cards }))
                })
            }
            What::Key(to) => {
                let next = epochs.get(&(epoch.epoch + 1));
                let device = self.device_at(tx, &members, to)?;
                match (next, device) {
                    (Some(next), Some(device)) if next.epoch > after => self
                        .wrap(&members, &next.key, device, at, vec![])?
                        .map(|message| (next.epoch, message)),
                    _ => None,
                }
            }
            What::Offer(to) if is_now && self.device_at(tx, &members, to)? == Some(meta.home) => {
                self.offer(tx, &members, meta.home, after, at)?
                    .map(|message| (after + 1, message))
            }
            _ => None,
        };
        let Some((number, message)) = piece else {
            return Ok(None);
        };
        let spot = Spot {
            tag: name,
            stream: NamesKey::new(&epoch.key, name).name(what),
            number,
        };
        let bytes = seal(epoch, &spot, &message)
            .map_err(|err| Error::Device(format!("cannot encrypt for the mailbox: {err}")))?;
        Ok(Some((number, bytes)))
    }

    fn device_at<T: Tx>(
        &self,
        tx: &T,
        members: &SpaceMembers,
        connection: ConnectionKey,
    ) -> Result<Option<DeviceKey>> {
        let contacts = self.contacts(tx, members)?;
        let mut all = contacts.iter();
        let found = all.find(|(_, contact)| contact.cert.connection == connection);
        Ok(found.map(|(&device, _)| device))
    }

    /// Take a piece that the server has brought for the space with the name `tag`. The same as
    /// [`Session::begin`], only that nobody has sent it.
    pub fn take_mail<T: Tx>(&mut self, tx: &mut T, spot: &Spot, bytes: &[u8]) -> Result<MailTaken> {
        let result = self.examine_mail(tx, spot, bytes);
        self.stop_after(tx, result)
    }

    fn examine_mail<T: Tx>(&mut self, tx: &mut T, spot: &Spot, bytes: &[u8]) -> Result<MailTaken> {
        let nothing = || Ok(MailTaken::Done(vec![]));
        let mut meta = self.member().meta(tx)?;
        let epochs = tx.epochs()?;
        let record = tx.mail()?;
        let epoch = (record.as_ref()).and_then(|it| known_as(&epochs, &it.server, spot.tag));
        let Some(epoch) = epoch else {
            return nothing();
        };
        let message = open(epoch, spot, bytes);
        // Entries that the home has signed and that are new here cost nothing, as in the exchange.
        let brings_more = match &message {
            Some(Message::Entries(entries)) => {
                meta = self.notice_end(tx, meta, entries)?;
                self.brings_more(tx, &meta, entries)?
            }
            _ => false,
        };
        if !brings_more && !self.can_take_mail(bytes.len()) {
            return Ok(MailTaken::Later);
        }
        let members = self.member().load_members(tx, &meta)?;
        // The log that says who this is may still be on its way. Nobody would bring this again. Under an
        // older name there is no such log anymore.
        let is_early = match &message {
            Some(Message::Contacts(contacts)) => (contacts.contacts.iter())
                .any(|it| !members.devices.contains_key(&it.device()) && it.verify().is_ok()),
            Some(Message::Cards(cards)) => (cards.cards.iter())
                .any(|it| !members.members.contains_key(&it.person) && it.verify().is_ok()),
            // For a new device, the home brings what is before that again, but after it.
            Some(Message::Entries(entries)) if meta.home != self.member().device => {
                self.are_early(tx, &meta, entries)?
            }
            _ => false,
        };
        if is_early && epoch.epoch == meta.epoch {
            return Ok(MailTaken::Later);
        }
        let handled = match message {
            Some(Message::Entries(entries)) => {
                Handled::More(Box::new(crate::exchange::Work::of(None, meta, entries)))
            }
            Some(Message::Changes(changes)) => {
                let handled = self.on_changes(tx, meta, &members, &epochs, None, &changes)?;
                if self.take_throttled() {
                    return Ok(MailTaken::Later);
                }
                handled
            }
            Some(Message::KeyWrap(key)) => {
                Handled::Done(self.on_mailed_key(tx, &meta, &members, &epochs, &key)?)
            }
            Some(Message::Contacts(contacts)) => {
                Handled::Done(self.on_contacts(tx, &members, &contacts.contacts)?)
            }
            Some(Message::Cards(cards)) => Handled::Done(self.take_cards(tx, &cards.cards)?),
            _ => return nothing(),
        };
        Ok(match handled {
            Handled::Done(messages) => MailTaken::Done(messages),
            Handled::More(work) => MailTaken::More(work),
        })
    }

    /// Save what the sync service has to remember about the mailbox.
    pub fn remember_mail<T: Tx>(&self, tx: &mut T, memory: Vec<u8>) -> Result<()> {
        let Some(record) = tx.mail()? else {
            return Ok(());
        };
        let records = Records {
            mail: Some(Some(MailRecord { memory, ..record })),
            ..Records::default()
        };
        tx.write(&[], &records)
    }

    /// The server was removed, and everybody knows it.
    pub fn forget_mail<T: Tx>(&self, tx: &mut T) -> Result<()> {
        if tx.meta()?.is_some_and(|meta| meta.server.is_some()) || tx.mail()?.is_none() {
            return Ok(());
        }
        let records = Records {
            mail: Some(None),
            ..Records::default()
        };
        tx.write(&[], &records)
    }
}

fn changes(space_tag: SpaceTag, envelopes: Vec<crate::envelope::Envelope>) -> Message {
    Message::Changes(Changes {
        space_tag,
        envelopes,
    })
}

/// The epoch of this name on the server.
fn known_as<'a>(
    epochs: &'a BTreeMap<u64, EpochRecord>,
    server: &Server,
    name: SpaceTag,
) -> Option<&'a EpochRecord> {
    let mut newest_first = epochs.values().rev();
    newest_first.find(|epoch| server.name_of(epoch.space_tag) == name)
}

/// Whether the key has to be replaced, and who needs a copy. `None` if everything is as it should be.
fn lacking_signers(members: &SpaceMembers) -> Option<(bool, Vec<PersonKey>)> {
    let server = members.server.as_ref()?;
    let owners = || (members.members.keys().copied()).filter(|&it| members.is_owner_person(it));
    let has_other = |it: &PersonKey| !members.is_owner_person(*it);
    if server.copies.keys().any(has_other) && server.signers.len() < MAX_SIGNERS {
        return Some((true, owners().collect()));
    }
    let lacking: Vec<_> = owners()
        .filter(|owner| !server.copies.contains_key(owner))
        .collect();
    (!lacking.is_empty() && server.copies.len() < MAX_COPIES).then_some((false, lacking))
}

fn digest(signer: SignerKey, keys: &[ConnectionKey]) -> Hash {
    let mut hasher = Hasher::new_derive_key(DOMAIN_MAIL_MEMBERS);
    hasher.update(&signer);
    keys.iter().for_each(|key| {
        hasher.update(&key.0);
    });
    Hash(hasher.finalize().into())
}
