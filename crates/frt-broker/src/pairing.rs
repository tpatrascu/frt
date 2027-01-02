//! Another device of the same person: the two computers become a pair.
//!
//! The new device shows a [code](Broker::pairing_code), and the old one [reads](Broker::pair_with) it.
//! Then both show six digits. Only after the user has [agreed](Broker::agree_to_pair) on the old
//! device, it gives the key of the person away, and after that an invitation to each space. The new
//! device joins with those as with any other invitation, but they only work for the same person.
//!
//! What both say, and why nobody in between can do anything, is in [`frt_sync::pairing`]. The sync
//! service carries the messages. It is not trusted: it sees no secret, and cannot choose the digits.
//!
//! A computer that has spaces of its own cannot get another person, because its devices are in the lists
//! of members there. Two computers of the same person can become a pair again. This brings the spaces that
//! have come since.

use std::collections::VecDeque;
use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use frt_sync::contact::Address;
use frt_sync::crypto::ConnectionKey;
use frt_sync::identity::Invitation;
use frt_sync::names::Name;
use frt_sync::pairing::{
    Gift, HeardByNew, HeardByOld, NewDevice, OldDevice, PairingCode, PairingError, PairingMessage,
};

use crate::Broker;
use crate::flow::SpaceKey;
use crate::grants::now_unix_secs;
use crate::install::{Manager, Work};
use crate::person::Person;
use crate::proto::OwnName;
use crate::serve::{PairNews, PairOrder};
use crate::sharing::Obstacle;
use crate::spaces::SpaceEvent;

/// How long a code waits for the addresses of this computer, as an invitation does.
const ADDRESSES: Duration = Duration::from_secs(5);
/// So many invitations can wait for their apps.
const MAX_OFFERED: usize = 1_000;

/// How far this computer is with another one of the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairingState {
    /// This is the new device. The other one has to read this code.
    Waiting { code: String },
    /// This is the old device, and the other one is not there yet.
    Connecting,
    /// The other device has to show the same digits. Only the user of the old device agrees to it.
    Compare { digits: String, is_old: bool },
    /// The key of the person and the spaces go over.
    Giving,
    /// It is done. So many spaces went over. On the new device they are still being copied.
    Done { spaces: u32 },
    /// It is over, and needs a new code.
    Failed { reason: String },
}

enum Side {
    New(NewDevice),
    Old {
        talk: OldDevice,
        /// What to say once the other one is there.
        hello: Option<PairingMessage>,
        other: ConnectionKey,
        /// For the invitations.
        addresses: Vec<String>,
        /// The spaces that the other device does not have yet.
        left: VecDeque<SpaceKey>,
    },
    Over,
}

pub(crate) struct Pairing {
    /// Of this attempt.
    number: u64,
    side: Side,
    /// The other device, on the new one.
    from: Option<ConnectionKey>,
    spaces: u32,
    state: PairingState,
}

/// Why it is over, for the user.
enum Failure {
    Talk(PairingError),
    Io(io::Error),
    /// The computer is somebody else's, and has spaces.
    HasSpaces,
    Lost,
}

impl From<PairingError> for Failure {
    fn from(err: PairingError) -> Self {
        Self::Talk(err)
    }
}

impl From<io::Error> for Failure {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Talk(err) => write!(f, "{err}"),
            Self::Io(err) => write!(f, "{err}"),
            Self::HasSpaces => f.write_str(
                "the new device has spaces of another person, so it cannot become one of yours",
            ),
            Self::Lost => f.write_str("the other device is not there, or not anymore"),
        }
    }
}

fn invalid(text: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, text)
}

impl Broker {
    /// This computer becomes another device of somebody who already has one. Returns the code that they
    /// have to read there. It works once, and for 15 minutes. Another attempt that is open ends.
    pub fn pairing_code(&self) -> io::Result<String> {
        // Not on the worker, which has to start the service.
        let addresses = self.event_loop.control().addresses(ADDRESSES)?;
        self.manage(move |m| m.pairing_code(&addresses))
    }

    /// Make the device that shows this code another one of the user. Another attempt that is open ends.
    pub fn pair_with(&self, code: &str) -> io::Result<()> {
        let code = read(code)?;
        let addresses = self.event_loop.control().addresses(ADDRESSES)?;
        self.manage(move |m| m.pair_with(code, addresses))
    }

    /// How far it is. `None` if there was nothing, or the user has closed it. Each change is a
    /// [`SpaceEvent::PairingChanged`].
    pub fn pairing(&self) -> io::Result<Option<PairingState>> {
        self.manage(|m| Ok(m.pairing_state()))
    }

    /// The user has compared the digits on this device. With `false` they are different, and nothing goes
    /// over. An error on the new device, which decides nothing.
    pub fn agree_to_pair(&self, is_same: bool) -> io::Result<()> {
        self.manage(move |m| m.agree_to_pair(is_same))
    }

    /// Give up, or close what is over.
    pub fn stop_pairing(&self) -> io::Result<()> {
        self.manage(|m| {
            m.stop_pairing();
            Ok(())
        })
    }
}

/// What the new device shows.
pub(crate) fn read(code: &str) -> io::Result<PairingCode> {
    let code = PairingCode::from_text(code.trim());
    code.map_err(|err| invalid(format!("this is not the code of a device: {err}")))
}

fn parsed(addresses: &[String]) -> Vec<Address> {
    let addresses = addresses.iter();
    let addresses = addresses.filter_map(|address| address.parse::<SocketAddr>().ok());
    addresses
        .filter_map(|address| Address::new(address.ip(), address.port()))
        .collect()
}

impl Manager {
    pub(crate) fn pairing_state(&self) -> Option<PairingState> {
        self.pairing.as_ref().map(|pairing| pairing.state.clone())
    }

    pub(crate) fn pairing_code(&mut self, addresses: &[String]) -> io::Result<String> {
        self.stop_pairing();
        let talk = NewDevice::new(self.connection).map_err(io::Error::other)?;
        let code = talk.code(parsed(addresses));
        let text = code.to_text().map_err(io::Error::other)?;
        let state = PairingState::Waiting { code: text.clone() };
        self.begin_pairing(Side::New(talk), state, PairOrder::Wait(code.promise));
        Ok(text)
    }

    pub(crate) fn pair_with(
        &mut self,
        code: PairingCode,
        addresses: Vec<String>,
    ) -> io::Result<()> {
        if code.connection == self.connection {
            return Err(invalid("this is the code of this computer itself"));
        }
        self.stop_pairing();
        let order = PairOrder::With {
            connection: code.connection.0,
            addresses: (code.addresses.iter())
                .map(|address| SocketAddr::new(address.ip(), address.port()).to_string())
                .collect(),
            promise: code.promise,
        };
        let other = code.connection;
        let (talk, hello) =
            OldDevice::new(self.connection, self.person().key(), code).map_err(io::Error::other)?;
        let side = Side::Old {
            talk,
            hello: Some(hello),
            other,
            addresses,
            left: VecDeque::new(),
        };
        self.begin_pairing(side, PairingState::Connecting, order);
        Ok(())
    }

    fn begin_pairing(&mut self, side: Side, state: PairingState, order: PairOrder) {
        let number = self.next_id();
        self.pairing = Some(Pairing {
            number,
            side,
            from: None,
            spaces: 0,
            state,
        });
        self.context.control.pair(number, order);
        self.pairing_changed();
    }

    fn pairing_changed(&self) {
        self.directory.log().tell(SpaceEvent::PairingChanged);
    }

    pub(crate) fn stop_pairing(&mut self) {
        if let Some(pairing) = self.pairing.take() {
            self.context.control.pair(pairing.number, PairOrder::End);
            self.pairing_changed();
        }
    }

    /// The new computer that gets the spaces now.
    pub(crate) fn paired_with(&self) -> Option<ConnectionKey> {
        match &self.pairing.as_ref()?.side {
            Side::Old { other, .. } => Some(*other),
            Side::New(_) | Side::Over => None,
        }
    }

    pub(crate) fn agree_to_pair(&mut self, is_same: bool) -> io::Result<()> {
        let is_asked = matches!(
            self.pairing_state(),
            Some(PairingState::Compare { is_old: true, .. })
        );
        if !is_asked {
            return Err(invalid("nobody asks this device"));
        }
        if !is_same {
            self.end_pairing(PairingState::Failed {
                reason: "the digits were different".into(),
            });
            return Ok(());
        }
        let card = self.card();
        let name = self.own_device_name();
        let person = self.person();
        let Some(pairing) = &mut self.pairing else {
            return Ok(());
        };
        let Side::Old { talk, .. } = &mut pairing.side else {
            return Ok(());
        };
        match person.give(talk, card.as_ref(), name.as_ref()) {
            Ok(gift) => {
                pairing.state = PairingState::Giving;
                self.context
                    .control
                    .pair(pairing.number, PairOrder::Say(gift.encode()));
                self.pairing_changed();
            }
            Err(err) => self.fail_pairing(&err.into()),
        }
        Ok(())
    }

    /// It is over, but the user has not seen that yet.
    fn end_pairing(&mut self, state: PairingState) {
        if let Some(pairing) = &mut self.pairing {
            pairing.side = Side::Over;
            pairing.state = state;
            self.context.control.pair(pairing.number, PairOrder::End);
            self.pairing_changed();
        }
    }

    fn fail_pairing(&mut self, failure: &Failure) {
        let reason = failure.to_string();
        self.end_pairing(PairingState::Failed { reason });
    }

    /// The sync service has heard something.
    pub(crate) fn pair_news(&mut self, number: u64, news: PairNews) {
        let current = self.pairing.as_ref();
        if !current.is_some_and(|it| it.number == number && !matches!(it.side, Side::Over)) {
            return;
        }
        let done = match news {
            PairNews::Reached(connection) => self.pair_reached(ConnectionKey(connection)),
            PairNews::Heard(message) => self.pair_heard(&message),
            PairNews::Lost => Err(Failure::Lost),
        };
        if let Err(failure) = done {
            self.fail_pairing(&failure);
        }
    }

    fn pair_reached(&mut self, connection: ConnectionKey) -> Result<(), Failure> {
        let Some(pairing) = &mut self.pairing else {
            return Ok(());
        };
        match &mut pairing.side {
            Side::New(_) => pairing.from = Some(connection),
            Side::Old { hello, .. } => {
                if let Some(hello) = hello.take() {
                    let hello = PairOrder::Say(hello.encode());
                    self.context.control.pair(pairing.number, hello);
                }
            }
            Side::Over => {}
        }
        Ok(())
    }

    fn pair_heard(&mut self, message: &[u8]) -> Result<(), Failure> {
        let message = PairingMessage::decode(message).map_err(PairingError::from)?;
        // Before the digits, so that the user does not compare them in vain.
        if let PairingMessage::Hello { person, .. } = &message
            && *person != self.person().key()
            && self.directory.lock().has_any()
        {
            return Err(Failure::HasSpaces);
        }
        let Some(pairing) = &mut self.pairing else {
            return Ok(());
        };
        let say = |message: PairingMessage| {
            let order = PairOrder::Say(message.encode());
            self.context.control.pair(pairing.number, order);
        };
        match &mut pairing.side {
            Side::New(talk) => {
                let from = pairing.from.ok_or(PairingError::OutOfTurn)?;
                match talk.hear(from, message)? {
                    HeardByNew::Show { reply, digits } => {
                        pairing.state = PairingState::Compare {
                            digits: digits.to_string(),
                            is_old: false,
                        };
                        say(*reply);
                        self.pairing_changed();
                    }
                    HeardByNew::Gift(gift) => self.take_gift(from, &gift)?,
                    HeardByNew::Space(invitation) => {
                        pairing.spaces += 1;
                        self.take_space(&invitation)?;
                    }
                    HeardByNew::End => {
                        let spaces = pairing.spaces;
                        self.end_pairing(PairingState::Done { spaces });
                    }
                }
            }
            Side::Old {
                talk, other, left, ..
            } => match talk.hear(message)? {
                HeardByOld::Compare(digits) => {
                    pairing.state = PairingState::Compare {
                        digits: digits.to_string(),
                        is_old: true,
                    };
                    self.pairing_changed();
                }
                HeardByOld::Taken(name) => {
                    let other = *other;
                    let me = self.context.person().key();
                    *left = self.context.directory.lock().spaces_with(me).into();
                    let number = pairing.number;
                    if let Some(name) = name {
                        self.name_device(other, Some(&name))?;
                    }
                    _ = self.tx.send(Work::PairNext { number });
                }
            },
            Side::Over => {}
        }
        Ok(())
    }

    /// This computer belongs to the person from now on. Its stores start again with another
    /// certificate, and the other device hears about it only after everything is saved.
    fn take_gift(&mut self, from: ConnectionKey, gift: &Gift) -> Result<(), Failure> {
        let is_other = gift.person != self.person().key();
        if is_other {
            // An invitation may have arrived while the user has compared the digits.
            if self.directory.lock().has_any() {
                return Err(Failure::HasSpaces);
            }
            let person = Person::replace(self.disk.broker_dir(), &gift.seed)?;
            self.set_person(person);
            self.step("person replaced");
        }
        let mut state = self.state.clone();
        let mine = if is_other { None } else { state.me.take() };
        let theirs = gift.card.as_ref().map(|card| OwnName {
            name: card.name.to_string(),
            number: card.number,
        });
        state.me = [mine, theirs]
            .into_iter()
            .flatten()
            .max_by_key(|me| me.number);
        self.save(state)?;
        if is_other {
            for id in self.database_ids() {
                if let Some(run) = self.control.serving(id)? {
                    self.discard_store(id, run)?;
                }
            }
        }
        if let Some(name) = &gift.device_name {
            self.name_device(from, Some(name))?;
        }
        let name = self.own_device_name();
        let Some(pairing) = &mut self.pairing else {
            return Ok(());
        };
        if let Side::New(talk) = &mut pairing.side {
            let taken = talk.taken(name.as_ref())?;
            pairing.state = PairingState::Giving;
            let order = PairOrder::Say(taken.encode());
            self.context.control.pair(pairing.number, order);
            self.pairing_changed();
        }
        Ok(())
    }

    /// Join a space of the other device, or keep the invitation until its app is here.
    fn take_space(&mut self, invitation: &Invitation) -> io::Result<()> {
        let text = invitation.to_text().map_err(io::Error::other)?;
        if self.join_or_wait(&text, invitation)? {
            let mut offered = self.directory.lock().offered().to_vec();
            if offered.len() < MAX_OFFERED {
                offered.push(text);
                self.directory.lock().set_offered(offered);
            }
        }
        self.keep_spaces()
    }

    /// Returns whether it has to wait for its app.
    fn join_or_wait(&mut self, text: &str, invitation: &Invitation) -> io::Result<bool> {
        Ok(matches!(
            self.join(text.to_owned(), invitation)?,
            Err(Obstacle::NeedsApp { .. } | Obstacle::NeedsVersion { .. })
        ))
    }

    /// Another app is here, and maybe spaces have waited for it.
    pub(crate) fn join_offered(&mut self) {
        let offered = self.directory.lock().offered().to_vec();
        if offered.is_empty() {
            return;
        }
        let now = now_unix_secs();
        let mut waiting = Vec::new();
        for text in offered {
            let Ok(invitation) = Invitation::from_text(&text) else {
                continue;
            };
            if invitation.expires <= now {
                continue;
            }
            match self.join_or_wait(&text, &invitation) {
                Ok(false) => {}
                Ok(true) => waiting.push(text),
                Err(err) => {
                    eprintln!("frt-broker: a space of another own device: {err}");
                    waiting.push(text);
                }
            }
        }
        self.directory.lock().set_offered(waiting);
        if let Err(err) = self.keep_spaces() {
            eprintln!("frt-broker: the members of spaces: {err}");
        }
        self.pairing_changed();
    }

    /// Invite the new device to the next space. One after the other, so that the worker also gets to do
    /// something else.
    pub(crate) fn pair_next(&mut self, number: u64) {
        let Some(pairing) = self.pairing.as_mut().filter(|it| it.number == number) else {
            return;
        };
        let Side::Old {
            left, addresses, ..
        } = &mut pairing.side
        else {
            return;
        };
        let next = left.pop_front();
        let addresses = addresses.clone();
        let done = match next {
            Some(key) => self.offer_space(key, addresses),
            None => self.last_word(),
        };
        if let Err(failure) = done {
            self.fail_pairing(&failure);
        }
    }

    fn offer_space(&mut self, key: SpaceKey, addresses: Vec<String>) -> Result<(), Failure> {
        let (id, space) = key;
        let name = self.names().space(key).text;
        let other = self.paired_with();
        let invited = self.invite(id, space, name, None, other, addresses);
        let Some(pairing) = &mut self.pairing else {
            return Ok(());
        };
        if let Side::Old { talk, .. } = &mut pairing.side {
            match invited {
                Ok(invited) => {
                    let invitation = Invitation::from_text(&invited.text);
                    let message = talk.space(&invitation.map_err(PairingError::from)?)?;
                    pairing.spaces += 1;
                    let order = PairOrder::Say(message.encode());
                    self.context.control.pair(pairing.number, order);
                }
                // One that does not open must not hold up all others.
                Err(err) => eprintln!("frt-broker: a space for another own device: {err}"),
            }
            let number = pairing.number;
            _ = self.tx.send(Work::PairNext { number });
        }
        Ok(())
    }

    fn last_word(&mut self) -> Result<(), Failure> {
        let Some(pairing) = &mut self.pairing else {
            return Ok(());
        };
        if let Side::Old { talk, .. } = &mut pairing.side {
            let end = talk.end()?;
            let spaces = pairing.spaces;
            let order = PairOrder::Say(end.encode());
            self.context.control.pair(pairing.number, order);
            self.end_pairing(PairingState::Done { spaces });
        }
        Ok(())
    }

    /// What this computer is called, for the other device.
    pub(crate) fn own_device_name(&self) -> Option<Name> {
        let given = self.state.devices.iter();
        let given = given
            .clone()
            .find(|one| one.connection == self.connection.0);
        if let Some(given) = given {
            return Name::new(&given.name).ok();
        }
        let host = std::fs::read_to_string("/proc/sys/kernel/hostname").ok()?;
        Name::new(host.trim()).ok()
    }
}
