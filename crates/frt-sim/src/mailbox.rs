//! Several computers of a space that use its server, for `--test mailbox`.
//!
//! Real are the sessions of `frt-sync`, the rules of the device in [`frt_net::mailbox`], the shelf and
//! the news of the server in `frt-box`, and what the broker signs. Invented are the network, the
//! clock and the stores, which are in memory. So a month takes a moment.
//!
//! Devices write, go off, meet others directly, join and are removed, servers and stores restart, and
//! answers get lost. In the end all devices are on, and **none of them ever meets another one
//! again**. Then everybody must have the same through the server alone, the server must have
//! nothing left, whoever was removed must not have got the new key, and nobody may ask the server
//! anything as long as nothing happens.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use frt_box::feed::Batch;
use frt_box::setup::SetupCode;
use frt_box::{
    AccountLimits, AccountSecret, Contents, CutOff, Feed, HelloOutcome, ListOutcome, News,
    NewsPiece, RegistrationPolicy, Request, Response, ServerSecret, Shelf, StreamId,
};
use frt_net::links::DatabaseId;
use frt_net::mailbox::{AskId, MailAction, MailRules, Mailbox, Place};
use frt_sync::apply::Outcome;
use frt_sync::change::{Change, Op, Step};
use frt_sync::contact::Contact;
use frt_sync::crypto::{
    ConnectionKey, ConnectionSecret, DeviceKey, DeviceSecret, EpochKey, PersonKey, PersonSecret,
    SpaceTag,
};
use frt_sync::decide::{Admission, Decided, Draft, Wish, admission};
use frt_sync::errors::{Error, Result as SyncResult};
use frt_sync::exchange::{Outgoing, Session};
use frt_sync::governance::{DeviceRecord, GovOp, LogPayload, Role};
use frt_sync::identity::{DeviceCert, JoinRequest};
use frt_sync::join::{create_invitation, join_in_memory};
use frt_sync::mail::{FromMail, MailStock, MailTaken, ToMail, list_number};
use frt_sync::ordered;
use frt_sync::server::SignerKey;
use frt_sync::tx::{Limit, Tx};
use frt_sync::tx_mem::MemTx;
use frt_sync::value::{Key, Value};

use crate::net_store::{NOTES, SCHEMA, TASKS, new_invitation};
use crate::rng::Rng;

type Result<T = ()> = std::result::Result<T, String>;
type Space = MemTx<'static>;

const SPACE: u64 = 7;
const DATABASE: DatabaseId = DatabaseId(1);
const PLACE: Place = Place {
    database: DATABASE,
    space: SPACE,
};
const SECOND: u64 = 1_000;
const MINUTE: u64 = 60 * SECOND;
const HOUR: u64 = 60 * MINUTE;
const START: u64 = 1_800_000_000_000;

macro_rules! counts {
    ($($name:ident: $text:literal, $least:literal;)*) => {
        /// What has happened in all runs.
        #[derive(Debug, Default)]
        pub struct Counts {
            pub steps: u64,
            $($name: u64,)*
        }

        impl Counts {
            pub fn all(&self) -> Vec<(&'static str, u64)> {
                vec![$(($text, self.$name),)*]
            }

            /// At least so often in 1,000 runs.
            #[expect(unused_comparisons, reason = "some of them can be missing")]
            pub fn too_rare(&self) -> Vec<&'static str> {
                let mut rare = Vec::new();
                $(if self.$name < $least { rare.push($text); })*
                rare
            }
        }
    };
}

counts! {
    writes: "changes", 1_000;
    requests: "requests to the server", 1_000;
    puts: "pieces brought", 1_000;
    news: "pieces in the news", 500;
    fetched: "times that pieces were fetched", 500;
    lists: "lists that the server has taken", 1_000;
    epochs: "epochs", 200;
    cuts: "lost connections", 200;
    lost_answers: "lost answers", 50;
    restarts: "stores that have ended", 100;
    wakes: "stores that had to open for the server", 50;
    services: "restarts of the sync service", 100;
    meetings: "direct meetings", 200;
    joins: "devices that have joined", 50;
    wiped: "servers that have lost everything", 30;
    removed: "devices that were removed", 200;
    unlisted: "devices that had to meet somebody, because of a known limit", 0;
    left: "servers that were removed", 200;
    second_owner: "removals by an owner that is not the home", 30;
    roles: "persons who became an owner, or were one", 300;
    gone_owners: "owners who were removed", 10;
    given: "owners who got the key for the server", 200;
    replaced: "keys for the server that were replaced", 50;
    attacks: "lists with a key that was replaced, all refused", 50;
    late: "runs in which only new owners could sign", 0;
    orphans: "servers that no owner had the key for", 0;
    saving: "runs with devices that save energy", 200;
}

fn text(err: Error) -> String {
    format!("{err:?}")
}

struct Computer {
    person: PersonSecret,
    secret: DeviceSecret,
    connection: ConnectionKey,
    tx: Space,
    /// `None` while the store does not run.
    session: Option<Session>,
    mailbox: Mailbox,
    saves: bool,
    is_on: bool,
    has_joined: bool,
    /// What the store knows about the mailbox on its current channel.
    at: Option<SpaceTag>,
    stock: Option<MailStock>,
    /// Of the store, and of the connection to the server.
    life: u64,
    conn: u64,
    is_connected: bool,
    /// So that messages on one channel stay in their order.
    said_at: u64,
    told_at: u64,
    news_at: u64,
    feed: Feed,
    tick_at: Option<u64>,
    /// When this store asks for another key, and whether it is the first one that does.
    renew: Option<(u64, bool)>,
}

impl Computer {
    fn device(&self) -> DeviceKey {
        self.secret.public()
    }

    fn session(&self) -> Session {
        Session::new(SCHEMA.clone(), SPACE, self.secret.clone())
    }

    fn key(&self) -> frt_box::ConnectionKey {
        frt_box::ConnectionKey(self.connection.0)
    }
}

enum Event {
    Connected(usize, u64, bool),
    Ask(usize, u64, AskId, Box<Request>),
    Answer(usize, u64, AskId, Response),
    News(usize, u64, News),
    /// To the store.
    Tell(usize, u64, FromMail),
    /// From the store.
    Said(usize, u64, ToMail),
    Open(usize),
    Tick(usize, u64),
    /// Look whether another key has to sign for the server.
    Renew(usize, u64),
}

struct World<'c> {
    rng: Rng,
    now: u64,
    number: u64,
    events: BTreeMap<(u64, u64), Event>,
    computers: Vec<Computer>,
    home: usize,
    shelf: Shelf,
    /// What the real server has on disk.
    contents: Contents,
    code: String,
    account: AccountSecret,
    has_server: bool,
    was_wiped: bool,
    /// Nobody could tell the server that it was removed.
    has_lost_key: bool,
    /// With the epoch that it must never reach.
    removed: BTreeMap<usize, u64>,
    /// Whose connection was not known in time to whoever closed the old name, and who that was. This
    /// is a known limit: such a device has to meet somebody.
    unlisted: BTreeMap<usize, usize>,
    /// Who has joined through somebody who was behind, so that it may lack a part of the log that nobody
    /// brings again. This is a known limit too.
    behind: BTreeSet<usize>,
    /// The owners, with all decisions that somebody has made, also if the home does not know them yet.
    owners: BTreeSet<PersonKey>,
    /// How many keys the server has seen, for each first one.
    signers: BTreeMap<SignerKey, usize>,
    /// How often each computer has brought the same piece.
    brought: BTreeMap<(usize, StreamId, u64), u32>,
    keys: u64,
    ids: u64,
    /// Nothing gets lost anymore.
    is_calm: bool,
    requests: u64,
    story: Vec<String>,
    counts: &'c mut Counts,
}

pub fn run(seed: u64, counts: &mut Counts) -> Result {
    let mut world = World::new(seed, counts)?;
    world
        .play()
        .map_err(|err| format!("{err}\n\n{}", world.story.join("\n")))
}

fn open_policy() -> RegistrationPolicy {
    RegistrationPolicy {
        open_registration: true,
        ..RegistrationPolicy::default()
    }
}

impl<'c> World<'c> {
    fn new(seed: u64, counts: &'c mut Counts) -> Result<Self> {
        let mut rng = Rng::new(seed);
        let count = 2 + rng.below(4);
        let home = rng.below(count);
        // The last computer can be another one of the first person.
        let has_second = count > 2 && home != count - 1 && rng.percent(30);
        let other_owner = (count > 2 && rng.percent(50)).then_some(1);
        let saving = rng.percent(40);
        let mut members = BTreeMap::new();
        let mut devices = Vec::new();
        let mut computers = Vec::new();
        for n in 0..count {
            let person = match has_second && n == count - 1 {
                true => 0,
                false => n,
            };
            let computer = computer(n, person, saving && rng.percent(50), rng.next());
            let role = match person {
                0 => Role::Owner,
                _ if Some(person) == other_owner => Role::Owner,
                _ => Role::Writer,
            };
            members.insert(computer.person.public(), role);
            let cert = DeviceCert::for_device(&computer.person, &computer.secret);
            devices.push(DeviceRecord::from_cert(cert));
            computers.push(computer);
        }
        let owners = members.iter().filter(|(_, role)| role.is_owner());
        let owners = owners.map(|(&person, _)| person).collect();
        let home_key = computers[home].device();
        for computer in &mut computers {
            let member = ordered::Member {
                schema: &SCHEMA,
                space: SPACE,
                device: computer.device(),
            };
            let key = EpochKey::from_bytes([1; 32]);
            (member.create_with_roster(
                &mut computer.tx,
                home_key,
                members.clone(),
                devices.clone(),
                key,
            ))
            .map_err(text)?;
            computer.has_joined = true;
        }
        let server = ServerSecret::from_seed([200; 32]).public();
        let account = AccountSecret::from_seed([201; 32]);
        let is_open = rng.percent(30);
        let code = SetupCode {
            server_key: server,
            addresses: vec!["192.0.2.1:4433".into()],
            account_seed: (!is_open).then(|| account.to_seed()),
        };
        counts.saving += u64::from(saving);
        let mut world = Self {
            rng,
            now: START,
            number: 0,
            events: BTreeMap::new(),
            computers,
            home,
            shelf: Shelf::new(open_policy()),
            contents: Contents::default(),
            code: code.encode().map_err(|err| format!("{err:?}"))?,
            account,
            has_server: false,
            was_wiped: false,
            has_lost_key: false,
            removed: BTreeMap::new(),
            unlisted: BTreeMap::new(),
            behind: BTreeSet::new(),
            owners,
            signers: BTreeMap::new(),
            brought: BTreeMap::new(),
            keys: 1,
            ids: 0,
            is_calm: false,
            requests: 0,
            story: vec![format!("{count} computers, home {home}")],
            counts,
        };
        world.add_account()?;
        for n in 0..count {
            world.set_contact(n)?;
            world.open_store(n)?;
            if world.computers[n].saves {
                let actions = world.computers[n].mailbox.set_saving(true, START);
                world.act(n, actions);
            }
        }
        Ok(world)
    }

    fn note(&mut self, line: impl FnOnce() -> String) {
        if self.story.len() < 4_000 {
            self.story.push(format!(
                "{:>9.3} {}",
                (self.now - START) as f64 / 1_000.0,
                line()
            ));
        }
    }

    fn add_account(&mut self) -> Result {
        let limits = AccountLimits::default();
        (self.shelf)
            .add_account(self.account.public(), None, limits, self.now)
            .map_err(|err| err.to_string())?;
        Ok(())
    }

    fn later(&mut self, after: u64, event: Event) {
        self.at(self.now + after, event);
    }

    fn at(&mut self, time: u64, event: Event) {
        self.number += 1;
        self.events.insert((time, self.number), event);
    }

    fn delay(&mut self) -> u64 {
        5 + self.rng.below(60) as u64
    }

    // The store.

    fn set_contact(&mut self, n: usize) -> Result {
        let now = self.now;
        let computer = &mut self.computers[n];
        let mut session = computer.session();
        session.set_now_ms(now);
        let number = (session.next_contact_number(&computer.tx, now / 1_000)).map_err(text)?;
        let contact = Contact::sign(session.secret(), computer.connection, vec![], number)
            .map_err(|err| err.to_string())?;
        (session.set_contact(&mut computer.tx, contact)).map_err(text)?;
        Ok(())
    }

    fn open_store(&mut self, n: usize) -> Result {
        if self.computers[n].session.is_some() || !self.computers[n].has_joined {
            return Ok(());
        }
        let now = self.now;
        let computer = &mut self.computers[n];
        computer.session = Some(computer.session());
        computer.life += 1;
        (computer.at, computer.stock, computer.renew) = (None, None, None);
        let actions = computer.mailbox.opened(DATABASE, now);
        self.act(n, actions);
        self.tell_stock(n, true)
    }

    fn close_store(&mut self, n: usize) {
        let now = self.now;
        let computer = &mut self.computers[n];
        if computer.session.take().is_some() {
            computer.life += 1;
            let actions = computer.mailbox.closed(DATABASE, now);
            self.act(n, actions);
        }
    }

    fn with<T>(
        &mut self,
        n: usize,
        step: impl FnOnce(&mut Session, &mut Space) -> SyncResult<T>,
    ) -> Result<T> {
        self.open_store(n)?;
        let now = self.now;
        let computer = &mut self.computers[n];
        let session = computer.session.as_mut().expect("just opened");
        session.set_now_ms(now);
        let result = step(session, &mut computer.tx).map_err(text)?;
        self.tell_stock(n, false)?;
        Ok(result)
    }

    /// As the real store does after each change.
    fn tell_stock(&mut self, n: usize, always: bool) -> Result {
        let now = self.now;
        let computer = &mut self.computers[n];
        let Some(session) = &mut computer.session else {
            return Ok(());
        };
        let stock =
            (session.mail_stock(&mut computer.tx, computer.at, now / 1_000)).map_err(text)?;
        if stock != computer.stock || always {
            computer.stock.clone_from(&stock);
            let said = stock.map_or(ToMail::Nothing, |stock| ToMail::Stock(Box::new(stock)));
            self.say(n, said);
        }
        self.look_at_signers(n)
    }

    /// As the real store does it.
    fn look_at_signers(&mut self, n: usize) -> Result {
        let now = self.now;
        let computer = &mut self.computers[n];
        let Some(session) = &computer.session else {
            return Ok(());
        };
        let due = session.signers_due(&computer.tx).map_err(text)?;
        let Some(due) = due else {
            computer.renew = None;
            return Ok(());
        };
        if (computer.renew).is_none_or(|(_, was_first)| due.is_first && !was_first) {
            let pause = match due.is_first {
                true => 1 + self.rng.below(200) as u64,
                false => MINUTE + self.rng.below(60_000) as u64,
            };
            let computer = &mut self.computers[n];
            computer.renew = Some((now + pause, due.is_first));
            let life = computer.life;
            self.at(now + pause, Event::Renew(n, life));
        }
        Ok(())
    }

    /// As the real broker does it.
    fn renew(&mut self, n: usize) -> Result {
        let computer = &mut self.computers[n];
        if computer.renew.is_none_or(|(at, _)| at > self.now) {
            return Ok(());
        }
        computer.renew = None;
        let Some(session) = &computer.session else {
            return Ok(());
        };
        let Some(due) = session.signers_due(&computer.tx).map_err(text)? else {
            return Ok(());
        };
        let next = due.replaces.then(|| seed(&mut self.rng));
        let person = &computer.person;
        let wish = frt_broker::mailbox::change_signers(person, &due.server, next, &due.owners)
            .ok_or_else(|| format!("{n} does not have the key"))?;
        self.note(|| {
            format!(
                "{n} gives {} owners a key, new: {}",
                due.owners.len(),
                due.replaces
            )
        });
        match due.replaces {
            true => self.counts.replaced += 1,
            false => self.counts.given += due.owners.len() as u64,
        }
        match self.decide(n, &wish)? {
            true => Ok(()),
            false => Err(format!("{n} could not change the key")),
        }
    }

    /// Somebody who was an owner still has the key from before, and the server knows a later one.
    fn attack(&mut self, n: usize) -> Result {
        let computer = &self.computers[n];
        if self.owners.contains(&computer.person.public()) {
            return Ok(());
        }
        let Some(record) = computer.tx.mail().map_err(text)? else {
            return Ok(());
        };
        let (server, person) = (record.server, &computer.person);
        let first = server.signers[0].key;
        if self
            .signers
            .get(&first)
            .is_none_or(|&seen| seen <= server.signers.len())
        {
            return Ok(());
        }
        let epochs = computer.tx.epochs().map_err(text)?;
        for epoch in epochs.values() {
            let (name, own) = (server.name_of(epoch.space_tag), [computer.connection]);
            let last = u64::MAX - 1;
            let list =
                frt_broker::mailbox::sign_list(person, &server, name, None, &own, false, last);
            let Some(list) = list else {
                return Ok(());
            };
            let result = self.shelf.register(list, self.now);
            self.contents.apply(&result.disk_ops);
            if result.outcome != frt_box::RegisterOutcome::Refused {
                return Err(format!(
                    "{n} is no owner, and the server says {:?}",
                    result.outcome
                ));
            }
            self.counts.attacks += 1;
        }
        Ok(())
    }

    fn say(&mut self, n: usize, said: ToMail) {
        // What goes between two processes has to survive it.
        let said = ToMail::decode(&said.encode()).expect("it was just encoded");
        let delay = self.rng.below(4) as u64;
        let computer = &mut self.computers[n];
        computer.said_at = computer.said_at.max(self.now + delay);
        let (time, life) = (computer.said_at, computer.life);
        self.at(time, Event::Said(n, life, said));
    }

    fn on_tell(&mut self, n: usize, said: FromMail) -> Result {
        let said = FromMail::decode(&said.encode()).map_err(|err| format!("{err:?}"))?;
        match said {
            FromMail::At { tag } => {
                self.computers[n].at = Some(tag);
                self.tell_stock(n, true)?;
            }
            FromMail::Load {
                id,
                what,
                after,
                up_to,
            } => {
                let computer = &self.computers[n];
                let at = computer.at.ok_or("nobody has said the name")?;
                let session = computer.session.as_ref().expect("it is open");
                let piece = session.mail_piece(&computer.tx, at, what, after, up_to);
                let piece = piece.map_err(text)?;
                self.say(n, ToMail::Piece { id, piece });
            }
            FromMail::Take { id, spot, bytes } => {
                let taken = self.with(n, |session, tx| {
                    let mut work = match session.take_mail(tx, &spot, &bytes)? {
                        MailTaken::Done(_) => return Ok(true),
                        MailTaken::Later => return Ok(false),
                        MailTaken::More(work) => work,
                    };
                    while session.go_on(tx, &mut work)?.is_none() {}
                    Ok(true)
                })?;
                self.say(n, ToMail::Taken { id, later: !taken });
            }
            FromMail::Sign {
                id,
                tag,
                replaces,
                is_empty,
                above,
            } => {
                let computer = &self.computers[n];
                let session = computer.session.as_ref().expect("it is open");
                let (connections, adds_only) = match is_empty {
                    true => (vec![], false),
                    false => {
                        let allowed = session.mail_members(&computer.tx).map_err(text)?;
                        (allowed.connections, allowed.lacks > 0)
                    }
                };
                let log = computer
                    .tx
                    .meta()
                    .map_err(text)?
                    .ok_or("no space")?
                    .log_number;
                let server = (computer.tx.mail().map_err(text)?)
                    .ok_or("no server")?
                    .server;
                let list = frt_broker::mailbox::sign_list(
                    &computer.person,
                    &server,
                    tag,
                    replaces,
                    &connections,
                    adds_only,
                    list_number(log, above),
                );
                let devices = computer.tx.devices().map_err(text)?;
                let epochs = computer.tx.epochs().map_err(text)?;
                let epoch = epochs.keys().next_back().copied().unwrap_or(0);
                for (at, other) in self.computers.iter().enumerate() {
                    let is_active = devices.get(&other.device()).is_some_and(|it| it.active);
                    let has_key = other.tx.epochs().map_err(text)?.contains_key(&epoch);
                    // Nobody is taken off the list for the same name.
                    let name = frt_box::SpaceTag(tag.0);
                    let is_there = self.shelf.authorize_tag(other.key(), name).is_some();
                    // Whoever has the key can wait until it is on the next list.
                    if is_active
                        && !(adds_only && replaces.is_none() && is_there)
                        && !connections.contains(&other.connection)
                        && (replaces.is_some() || !has_key)
                    {
                        self.unlisted.insert(at, n);
                    }
                }
                if replaces.is_some() {
                    // Nobody can bring anything under the old name anymore. A device that has joined has
                    // no log from before that, and perhaps nobody had brought it yet.
                    let first = computer.tx.log(0, Limit::count(1)).map_err(text)?;
                    let first = first.first().map_or(0, |entry| entry.number);
                    for (other, its) in self.computers.iter().enumerate() {
                        let meta = its.tx.meta().map_err(text)?;
                        if meta.is_some_and(|meta| meta.log_number + 1 < first) {
                            self.unlisted.insert(other, self.home);
                        }
                    }
                }
                let list = list.map(|list| Request::Register(list).encode());
                self.say(n, ToMail::List { id, list });
            }
            FromMail::Remember { memory } => {
                self.with(n, |session, tx| session.remember_mail(tx, memory))?;
            }
            FromMail::Forget => {
                self.with(n, |session, tx| session.forget_mail(tx))?;
                self.tell_stock(n, true)?;
            }
        }
        Ok(())
    }

    // The network.

    fn act(&mut self, n: usize, actions: Vec<MailAction>) {
        for action in actions {
            match action {
                MailAction::Connect { .. } => {
                    let delay = self.delay();
                    let computer = &mut self.computers[n];
                    computer.conn += 1;
                    let event = Event::Connected(n, computer.conn, computer.is_on);
                    self.later(delay, event);
                }
                MailAction::Close(_) => self.forget_conn(n),
                MailAction::Ask { ask, request, .. } => {
                    self.note(|| format!("{n} asks {}", short(&request)));
                    let (delay, conn) = (self.delay(), self.computers[n].conn);
                    self.later(delay, Event::Ask(n, conn, ask, request));
                }
                MailAction::Tell { said, .. } => {
                    let delay = self.rng.below(4) as u64;
                    let computer = &mut self.computers[n];
                    computer.told_at = computer.told_at.max(self.now + delay);
                    let (time, life) = (computer.told_at, computer.life);
                    self.at(time, Event::Tell(n, life, said));
                }
                MailAction::Want(_) => {
                    self.counts.wakes += 1;
                    let delay = 50 + self.delay();
                    self.later(delay, Event::Open(n));
                }
                MailAction::State { .. } => {}
            }
        }
        let computer = &mut self.computers[n];
        let next = computer.mailbox.next_tick(self.now);
        if next != computer.tick_at {
            computer.tick_at = next;
            if let Some(time) = next {
                self.at(time, Event::Tick(n, time));
            }
        }
    }

    fn forget_conn(&mut self, n: usize) {
        let computer = &mut self.computers[n];
        computer.conn += 1;
        computer.is_connected = false;
        computer.feed = Feed::new(computer.key());
        computer.news_at = 0;
    }

    fn cut(&mut self, n: usize) {
        if !self.computers[n].is_connected {
            return;
        }
        self.note(|| format!("{n} loses the server"));
        self.forget_conn(n);
        let server = self.server_key();
        let now = self.now;
        let actions = self.computers[n].mailbox.ended(server, now);
        self.act(n, actions);
    }

    fn server_key(&self) -> frt_sync::server::ServerKey {
        let server = ServerSecret::from_seed([200; 32]).public();
        frt_sync::server::ServerKey(server.0)
    }

    fn handle(&mut self, event: Event) -> Result {
        let now = self.now;
        match event {
            Event::Connected(n, conn, is_on) => {
                if self.computers[n].conn != conn {
                    return Ok(());
                }
                let server = self.server_key();
                let computer = &mut self.computers[n];
                // The real server knows the keys on its lists, and lets others in only for an account.
                computer.is_connected = is_on && computer.is_on;
                let actions = match computer.is_connected {
                    true => computer.mailbox.connected(server, now),
                    false => computer.mailbox.ended(server, now),
                };
                self.act(n, actions);
            }
            Event::Ask(n, conn, ask, request) => {
                if self.computers[n].conn == conn {
                    self.serve(n, ask, *request)?;
                }
            }
            Event::Answer(n, conn, ask, response) => {
                if self.computers[n].conn == conn {
                    let actions = self.computers[n].mailbox.answered(ask, response, now);
                    self.act(n, actions);
                }
            }
            Event::News(n, conn, news) => {
                if self.computers[n].conn == conn {
                    let server = self.server_key();
                    let actions = self.computers[n].mailbox.news(server, news, now);
                    self.act(n, actions);
                }
            }
            Event::Tell(n, life, said) => {
                if self.computers[n].life == life {
                    self.on_tell(n, said)?;
                }
            }
            Event::Said(n, life, said) => {
                if self.computers[n].life == life {
                    if let ToMail::Nothing = said {
                        self.note(|| format!("{n} has no server"));
                    }
                    let actions = self.computers[n].mailbox.on_store(PLACE, said, now);
                    self.act(n, actions);
                }
            }
            Event::Open(n) => self.open_store(n)?,
            Event::Renew(n, life) => {
                if self.computers[n].life == life {
                    self.renew(n)?;
                }
            }
            Event::Tick(n, time) => {
                if self.computers[n].tick_at == Some(time) {
                    self.computers[n].tick_at = None;
                    let actions = self.computers[n].mailbox.tick(now);
                    self.act(n, actions);
                }
            }
        }
        Ok(())
    }

    /// The server.
    fn serve(&mut self, n: usize, ask: AskId, request: Request) -> Result {
        let request = Request::decode(&request.encode()).map_err(|err| format!("{err:?}"))?;
        self.requests += 1;
        self.counts.requests += 1;
        let (now, caller) = (self.now, self.computers[n].key());
        let address = "192.0.2.9:1".parse().expect("an address");
        let mut gone = CutOff::default();
        let mut recipients = Vec::new();
        let response = match request {
            Request::CreateAccount(request) => {
                let ip = std::net::IpAddr::from([192, 0, 2, n as u8]);
                let result = self.shelf.create_account(request, ip, now);
                gone.add(result.cut_off);
                Response::CreateAccount(result.outcome)
            }
            Request::Register(list) => {
                let chain = list
                    .signers
                    .first()
                    .map(|first| (first.key.0, list.signers.len()));
                let result = self.shelf.register(list, now);
                self.contents.apply(&result.disk_ops);
                let is_ok = matches!(
                    result.outcome,
                    frt_box::RegisterOutcome::Ok | frt_box::RegisterOutcome::Added
                );
                self.counts.lists += u64::from(is_ok);
                if let (true, Some((first, place))) = (is_ok, chain) {
                    let seen = self.signers.entry(first).or_default();
                    *seen = place.max(*seen);
                }
                gone.add(result.cut_off);
                Response::Register(result.outcome)
            }
            Request::Hello(request) => {
                let result = self.shelf.hello(caller, request, address, now);
                self.contents.apply(&result.disk_ops);
                gone.add(result.cut_off);
                Response::Hello(result.outcome)
            }
            Request::List(request) => {
                let tag = request.tag;
                let round = self.computers[n].feed.ask(tag);
                let result = self.shelf.list(caller, request, now);
                self.contents.apply(&result.disk_ops);
                gone.add(result.cut_off);
                let position = match &result.outcome {
                    ListOutcome::Streams { position, .. } => Some(*position),
                    ListOutcome::Unknown => None,
                };
                self.computers[n].feed.start(tag, round, position);
                Response::List(result.outcome)
            }
            Request::Put(request) => {
                self.counts.puts += 1;
                let piece = (n, request.stream.id, request.number);
                let times = self.brought.entry(piece).or_default();
                *times += 1;
                if *times > 40 {
                    return Err(format!("{n} brings the same piece again and again"));
                }
                let result = self.shelf.put(caller, request, now);
                self.contents.apply(&result.disk_ops);
                // Before the news, as in the real one.
                self.end_news(&result.cut_off);
                gone.add(result.cut_off);
                if let Some(notice) = result.notify {
                    self.counts.news += 1;
                    for computer in &mut self.computers {
                        if computer.is_connected && notice.recipients.contains(&computer.key()) {
                            computer.feed.push(&notice.item);
                        }
                    }
                    recipients.extend(notice.recipients);
                }
                Response::Put(result.outcome)
            }
            Request::Get(request) => {
                self.counts.fetched += 1;
                let result = self.shelf.get(caller, request, now);
                self.contents.apply(&result.disk_ops);
                gone.add(result.cut_off);
                Response::Get(self.contents.read(result.outcome))
            }
            Request::Done(request) => {
                let result = self.shelf.done(caller, request, now);
                self.contents.apply(&result.disk_ops);
                gone.add(result.cut_off);
                Response::Done(result.outcome)
            }
        };
        self.end_news(&gone);
        // The real one deletes only some at a time, between other calls.
        let most = self.rng.below(20);
        self.contents.apply(&self.shelf.tidy(most));
        self.shelf.assert_invariants();
        let is_lost = !self.is_calm && self.rng.percent(1);
        self.note(|| format!("{n} gets {}", short_answer(&response)));
        let (delay, conn) = (self.delay(), self.computers[n].conn);
        if is_lost {
            self.counts.lost_answers += 1;
            self.cut(n);
        } else {
            self.later(delay, Event::Answer(n, conn, ask, response));
        }
        for other in 0..self.computers.len() {
            let key = self.computers[other].key();
            if gone.devices.contains(&key) {
                // The answer may still arrive, or not.
                self.cut(other);
            } else if recipients.contains(&key)
                || other == n
                || gone.news.iter().any(|(of, _)| *of == key)
            {
                self.send_news(other);
            }
        }
        Ok(())
    }

    /// These devices were taken off a list and are still in another space.
    fn end_news(&mut self, gone: &CutOff) {
        for (key, tag) in &gone.news {
            for computer in &mut self.computers {
                if computer.is_connected && computer.key() == *key {
                    computer.feed.cut_off(*tag);
                }
            }
        }
    }

    fn send_news(&mut self, n: usize) {
        while let Some((tag, most)) = self.computers[n].feed.next(&BTreeSet::new()) {
            let Some(batch) = self.computers[n].feed.take(tag, most) else {
                return;
            };
            let news = match batch {
                Batch::Behind(tag) => News::Behind { tag },
                Batch::Pieces(pieces) => News::Pieces {
                    tag,
                    position: pieces.last().expect("never empty").0.position,
                    pieces: (pieces.iter())
                        .filter(|(_, told)| *told != frt_box::feed::Told::Own)
                        .map(|(item, _)| NewsPiece {
                            stream: item.stream,
                            number: item.number,
                            size: item.size,
                            bytes: item.bytes.clone(),
                        })
                        .collect(),
                },
            };
            let delay = self.delay();
            let computer = &mut self.computers[n];
            computer.news_at = computer.news_at.max(self.now + delay);
            let (time, conn) = (computer.news_at, computer.conn);
            self.at(time, Event::News(n, conn, news));
        }
    }

    fn run_for(&mut self, time: u64) -> Result {
        let end = self.now + time;
        let mut count = 0;
        while let Some((&(time, _), _)) = self.events.first_key_value()
            && time <= end
        {
            let (_, event) = self.events.pop_first().expect("just seen");
            self.now = self.now.max(time);
            self.handle(event)?;
            count += 1;
            if count > 300_000 {
                return Err("it never becomes quiet".into());
            }
        }
        self.now = end;
        Ok(())
    }

    // What users do.

    /// Two devices reach each other, and say all that they have to say.
    fn meet(&mut self, a: usize, b: usize) -> Result {
        if a == b || !self.computers[a].has_joined || !self.computers[b].has_joined {
            return Ok(());
        }
        let devices = [a, b].map(|n| self.computers[n].device());
        let mut messages = VecDeque::new();
        for (from, to) in [(a, devices[1]), (b, devices[0])] {
            let said = self.with(from, |session, tx| session.connect(tx, to))?;
            messages.extend(said.into_iter().map(|out| (from, out)));
        }
        let mut count = 0;
        while let Some((from, Outgoing { to, message })) = messages.pop_front() {
            let at = if from == a { b } else { a };
            if to != self.computers[at].device() {
                continue;
            }
            count += 1;
            if count > 5_000 {
                return Err(format!("{a} and {b} never stop talking"));
            }
            let said = self.with(at, |session, tx| session.handle(tx, &message))?;
            messages.extend(said.into_iter().map(|out| (at, out)));
            self.now += 1;
        }
        for (at, other) in [(a, devices[1]), (b, devices[0])] {
            let session = self.computers[at].session.as_mut();
            session.expect("it has just talked").disconnect(other);
        }
        Ok(())
    }

    fn change(&mut self, n: usize) -> Result {
        let id = Value::UInt64(SPACE);
        let steps = (0..1 + self.rng.below(3)).map(|_| {
            let title = |rng: &mut Rng| {
                (frt_sync::schema::ColumnNo(2), {
                    Value::Text(format!("title {}", rng.below(1_000)))
                })
            };
            let known = 1 + self.ids;
            let (table, op, key, set) = match self.rng.below(10) {
                0..5 => {
                    self.ids += 1;
                    (TASKS, Op::Insert, self.ids, vec![title(&mut self.rng)])
                }
                5..8 => {
                    let key = self.rng.below(known as usize) as u64;
                    (TASKS, Op::Update, key, vec![title(&mut self.rng)])
                }
                8 => (
                    TASKS,
                    Op::Delete,
                    self.rng.below(known as usize) as u64,
                    vec![],
                ),
                _ => {
                    self.ids += 1;
                    let text = "x".repeat(1 + self.rng.below(40_000));
                    let set = vec![(frt_sync::schema::ColumnNo(2), Value::Text(text))];
                    (NOTES, Op::Insert, self.ids, set)
                }
            };
            Step {
                table,
                key: Key(vec![id.clone(), Value::UInt64(key)]),
                op,
                set,
                add: vec![],
                expect: vec![],
            }
        });
        let steps = steps.collect();
        let Ok(change) = Change::new(&SCHEMA, steps) else {
            return Ok(());
        };
        let (outcome, _) = self.with(n, |session, tx| session.local(tx, &change))?;
        if let Outcome::Applied(_) = outcome {
            self.counts.writes += 1;
            self.note(|| format!("{n} writes"));
        }
        Ok(())
    }

    fn decide(&mut self, n: usize, wish: &Wish) -> Result<bool> {
        let person = self.computers[n].person.clone();
        let draft = match self.with(n, |session, tx| match Draft::new(session, tx, wish) {
            Err(Error::Device(_)) => Ok(None),
            other => other.map(Some),
        })? {
            Some(draft) => draft,
            None => return Ok(false),
        };
        let signed = draft.sign(&person);
        let decided = self.with(n, |session, tx| draft.save(session, tx, signed))?;
        Ok(matches!(decided, Decided::Saved(_)))
    }

    fn members(&self, n: usize) -> Result<BTreeMap<frt_sync::crypto::PersonKey, Role>> {
        self.computers[n].tx.members().map_err(text)
    }

    fn is_owner(&self, n: usize) -> Result<bool> {
        let role = self.members(n)?.remove(&self.computers[n].person.public());
        Ok(role.is_some_and(Role::is_owner))
    }

    /// Somebody who is an owner, and knows it.
    fn boss(&self) -> Result<usize> {
        let mut here = self.here().into_iter();
        let is_boss = |n: &usize| {
            let is_known = self.owners.contains(&self.computers[*n].person.public());
            is_known && self.is_owner(*n).is_ok_and(|is_owner| is_owner)
        };
        here.find(is_boss)
            .ok_or_else(|| "nobody is an owner".into())
    }

    /// Whether the home knows all that this person has decided.
    fn is_confirmed(&self, person: PersonKey) -> Result<bool> {
        for computer in &self.computers {
            if computer.person.public() == person && !computer.tx.outbox().map_err(text)?.is_empty()
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Whether the home may not know yet what somebody has decided about the role of this person.
    fn has_open_role(&self, person: PersonKey) -> Result<bool> {
        for n in self.here() {
            let open = self.computers[n].tx.outbox().map_err(text)?;
            let is_role = |payload: &LogPayload| match payload {
                LogPayload::Governance(it) => {
                    matches!(&it.op, GovOp::SetRole { person: of, .. } if *of == person)
                }
                LogPayload::Data(_) => false,
            };
            if open.iter().any(|own| is_role(&own.payload)) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Somebody becomes an owner, or is not one anymore.
    fn set_role(&mut self) -> Result {
        let here = self.here();
        let (by, who) = (*self.rng.pick(&here), *self.rng.pick(&here));
        let [own, person] = [by, who].map(|n| self.computers[n].person.public());
        let is_owner = self.owners.contains(&person);
        // If somebody else has just decided the opposite, the home might see it the other way round.
        let knows = (self.members(by)?.get(&person)).map(|role| role.is_owner()) == Some(is_owner);
        if !knows || self.has_open_role(person)? || !self.may_decide(by, own, person, is_owner)? {
            return Ok(());
        }
        let role = match is_owner {
            true => Role::Writer,
            false => Role::Owner,
        };
        if self.decide(by, &Wish::SetRole { person, role })? {
            self.note(|| format!("{by} makes {who} a {role:?}"));
            self.counts.roles += 1;
            match is_owner {
                true => self.owners.remove(&person),
                false => self.owners.insert(person),
            };
        }
        Ok(())
    }

    /// In this simple model, all that somebody decides has to count. So nobody decides anything who is an
    /// owner no longer, and nobody stops being one before the home knows all that they have decided.
    fn may_decide(
        &self,
        by: usize,
        own: PersonKey,
        other: PersonKey,
        was_owner: bool,
    ) -> Result<bool> {
        Ok(own != other
            && self.owners.contains(&own)
            && self.is_owner(by)?
            && self.members(by)?.contains_key(&other)
            && (!(was_owner || self.owners.contains(&other)) || self.is_confirmed(other)?))
    }

    fn here(&self) -> Vec<usize> {
        let all = 0..self.computers.len();
        all.filter(|n| self.computers[*n].has_joined && !self.removed.contains_key(n))
            .collect()
    }

    fn set_server(&mut self) -> Result {
        let boss = self.boss()?;
        let person = self.computers[boss].person.public();
        let seeds = [seed(&mut self.rng), seed(&mut self.rng)];
        let owners = self
            .members(boss)?
            .into_iter()
            .filter(|(_, role)| role.is_owner());
        let owners: Vec<_> = owners.map(|(person, _)| person).collect();
        let [account, signer] = seeds;
        let server = frt_broker::mailbox::enter(person, &owners, &self.code, account, signer);
        let server = Some(server.map_err(|err| err.to_string())?);
        if self.decide(boss, &Wish::SetServer { server })? {
            self.note(|| format!("{boss} enters the server"));
            self.has_server = true;
            // It counts as soon as the home has put it into the log, and then the others hear of it.
            self.meet(boss, self.home)?;
            for n in self.here() {
                self.meet(self.home, n)?;
            }
        }
        Ok(())
    }

    /// Somebody removes somebody else.
    fn remove(&mut self) -> Result {
        let here = self.here();
        let (by, who) = (*self.rng.pick(&here), *self.rng.pick(&here));
        if by == who || who == self.home || here.len() <= 2 {
            return Ok(());
        }
        let [own, person] = [by, who].map(|n| self.computers[n].person.public());
        let device = self.computers[who].device();
        let epoch = self.epoch(by)?;
        // Only the first person can have two.
        let all = self.computers.iter();
        let has_two = all.filter(|other| other.person.public() == person).count() > 1;
        let was_owner = !has_two && self.owners.contains(&person);
        let is_possible = match own == person {
            true => self.owners.contains(&own) && self.is_owner(by)? && self.is_confirmed(own)?,
            false => self.may_decide(by, own, person, was_owner)?,
        };
        if !is_possible {
            return Ok(());
        }
        let wish = match has_two {
            true => Wish::RemoveDevice { person, device },
            false => Wish::RemoveMember { person },
        };
        // The same person cannot have two removals at the same time in this simple model.
        if self.computers[by].tx.epochs().map_err(text)?.len() as u64 != self.keys {
            return Ok(());
        }
        if self.decide(by, &wish)? {
            self.note(|| format!("{by} removes {who}"));
            self.keys += 1;
            self.counts.epochs += 1;
            self.counts.removed += 1;
            self.counts.second_owner += u64::from(by != self.home);
            self.removed.insert(who, epoch + 1);
            if was_owner {
                self.owners.remove(&person);
                self.counts.gone_owners += 1;
            }
        }
        Ok(())
    }

    fn epoch(&self, n: usize) -> Result<u64> {
        let meta = self.computers[n].tx.meta().map_err(text)?;
        Ok(meta.ok_or("no space")?.epoch)
    }

    /// A new device of a new person. Everything for it happens directly, as in the plan.
    fn join(&mut self) -> Result {
        let n = self.computers.len();
        if n >= 7 {
            return Ok(());
        }
        // The only owner may not have heard of it yet.
        let Ok(host) = self.boss() else {
            return Ok(());
        };
        let seed = self.rng.next();
        let computer = computer(n, n, false, seed);
        let (secret, connection) = (computer.secret.clone(), computer.connection);
        let cert = DeviceCert::for_device(&computer.person, &secret);
        self.computers.push(computer);
        let owner = self.computers[host].person.clone();
        let device = self.computers[host].device();
        let now = self.now;
        let new = new_invitation(Role::Writer, connection, vec![], now);
        let invitation = self.with(host, |_, tx| {
            create_invitation(tx, SPACE, owner.public(), device, new)
        })?;
        let request = JoinRequest::create(&invitation, &secret, cert).map_err(|e| e.to_string())?;
        for _ in 0..3 {
            let step = self.with(host, |session, tx| {
                admission(session, tx, owner.public(), &request, now / 1_000)
            })?;
            let response = match step {
                Admission::Admit(draft) => {
                    let signed = draft.sign(&owner);
                    self.with(host, |session, tx| draft.save(session, tx, signed))?;
                    self.meet(host, self.home)?;
                    continue;
                }
                Admission::Key(key) => key.answer(&owner).map_err(text)?,
                Admission::Answer(response) => *response,
                Admission::Look { .. } => break,
            };
            if response.key_package.is_none() {
                self.meet(host, self.home)?;
                continue;
            }
            let (others, new) = self.computers.split_at_mut(n);
            join_in_memory(
                &others[host].tx,
                &mut new[0].tx,
                &SCHEMA,
                &secret,
                &response,
            )
            .map_err(text)?;
            new[0].has_joined = true;
            let end = |n: usize| -> Result<_> {
                let meta = self.computers[n].tx.meta().map_err(text)?;
                let meta = meta.ok_or("no space")?;
                Ok((meta.epoch, meta.log_number))
            };
            let (epoch, log) = end(n)?;
            if epoch < self.keys || log < end(self.home)?.1 {
                self.behind.insert(n);
            }
            self.set_contact(n)?;
            self.open_store(n)?;
            self.meet(host, n)?;
            self.counts.joins += 1;
            self.note(|| format!("{n} joins"));
            return Ok(());
        }
        Ok(())
    }

    fn set_on(&mut self, n: usize, is_on: bool) {
        self.computers[n].is_on = is_on;
        if is_on {
            let now = self.now;
            let actions = self.computers[n].mailbox.try_again(now);
            self.act(n, actions);
        } else {
            self.cut(n);
        }
    }

    fn restart_service(&mut self, n: usize) -> Result {
        self.counts.services += 1;
        self.forget_conn(n);
        let seed = self.rng.next();
        let computer = &mut self.computers[n];
        computer.mailbox = Mailbox::new(MailRules::default(), seed);
        let saves = computer.saves;
        computer.tick_at = None;
        let now = self.now;
        let actions = computer.mailbox.set_saving(saves, now);
        self.act(n, actions);
        // The channel to the store is a new one.
        self.computers[n].life += 1;
        let was_open = self.computers[n].session.is_some();
        self.computers[n].session = None;
        match was_open {
            true => self.open_store(n),
            // The broker opens all stores once to hear what they have.
            false => {
                self.open_store(n)?;
                Ok(())
            }
        }
    }

    fn step(&mut self) -> Result {
        let n = *self.rng.pick(&self.here());
        match self.rng.below(100) {
            0..34 => self.change(n)?,
            34..40 | 94..98 => self.set_role()?,
            40..52 => {
                let is_on = self.computers[n].is_on;
                self.note(|| format!("{n} is {}", if is_on { "off" } else { "on" }));
                self.set_on(n, !is_on);
            }
            52..60 => {
                self.counts.cuts += 1;
                self.cut(n);
            }
            60..68 => {
                self.counts.restarts += 1;
                self.close_store(n);
            }
            68..72 => self.restart_service(n)?,
            72..80 => {
                let other = *self.rng.pick(&self.here());
                self.counts.meetings += 1;
                self.note(|| format!("{n} meets {other}"));
                self.meet(n, other)?;
            }
            80..86 => self.remove()?,
            86..89 => self.join()?,
            89..91 if self.has_server && !self.was_wiped && self.rng.percent(30) => {
                // The disk of the server is gone, and it has only its key and its accounts.
                self.note(|| "the server has lost everything".into());
                self.was_wiped = true;
                self.counts.wiped += 1;
                self.shelf = Shelf::new(open_policy());
                self.contents = Contents::default();
                // Former owners can sign again, until somebody has told it about the next key.
                self.signers.clear();
                self.add_account()?;
                for n in 0..self.computers.len() {
                    self.cut(n);
                }
            }
            91..94 => {
                self.note(|| "the server restarts".into());
                for n in 0..self.computers.len() {
                    self.cut(n);
                }
            }
            _ => {
                for n in 0..self.computers.len() {
                    self.attack(n)?;
                }
            }
        }
        Ok(())
    }

    fn play(&mut self) -> Result {
        let count = self.computers.len();
        for a in 0..count {
            for b in 0..a {
                self.meet(a, b)?;
            }
        }
        for _ in 0..self.rng.below(6) {
            self.step()?;
        }
        self.set_server()?;
        if !self.has_server {
            return Err("the server could not be entered".into());
        }
        for _ in 0..5 + self.rng.below(40) {
            self.counts.steps += 1;
            self.step()?;
            let time = match self.rng.below(10) {
                0..4 => self.rng.below(500) as u64,
                4..8 => self.rng.below(60_000) as u64,
                _ => self.rng.below(3_600_000) as u64,
            };
            self.run_for(time)?;
        }
        self.finish()
    }

    fn finish(&mut self) -> Result {
        self.note(|| "everybody is on, and nobody meets anybody".into());
        self.is_calm = true;
        for n in self.here() {
            self.open_store(n)?;
            self.set_on(n, true);
            self.computers[n].saves = false;
            let now = self.now;
            let actions = self.computers[n].mailbox.set_saving(false, now);
            self.act(n, actions);
        }
        self.run_for(90 * MINUTE)?;
        let knows = |n: &usize| {
            let stock = self.computers[*n].stock.as_ref();
            stock.is_some_and(|stock| stock.can_sign && stock.waits_hours == 0)
        };
        if !self.here().iter().any(knows) {
            // Whoever can sign has just joined, and leaves it to others for a day.
            self.counts.late += 1;
            self.run_for(25 * HOUR)?;
        }
        for n in std::mem::take(&mut self.behind) {
            let log = |n: usize| -> Result<_> {
                let meta = self.computers[n].tx.meta().map_err(text)?;
                Ok(meta.map(|meta| meta.log_number))
            };
            if log(n)? < log(self.home)? {
                self.unlisted.insert(n, self.home);
            }
        }
        for (n, signer) in std::mem::take(&mut self.unlisted) {
            if !self.removed.contains_key(&n) && !self.removed.contains_key(&signer) {
                self.counts.unlisted += 1;
                self.note(|| format!("{n} was not on a list, and meets {signer}"));
                self.meet(n, signer)?;
                self.run_for(90 * MINUTE)?;
            }
        }
        if !self.has_signer() {
            // Whoever had the key was removed before anybody else got it. Then the server has to be entered
            // again.
            self.counts.orphans += 1;
            self.note(|| "no owner can sign for the server".into());
            let boss = self.boss()?;
            self.decide(boss, &Wish::SetServer { server: None })?;
            let here = self.here();
            for (&a, &b) in here.iter().flat_map(|a| here.iter().map(move |b| (a, b))) {
                self.meet(a, b)?;
            }
            self.run_for(90 * MINUTE)?;
            self.has_lost_key = true;
            self.set_server()?;
            self.run_for(90 * MINUTE)?;
        }
        self.check()?;
        self.check_signers()?;
        self.check_silence()?;
        self.end_server()
    }

    fn rows(&self, n: usize) -> BTreeSet<String> {
        let rows = self.computers[n].tx.rows().values().flatten();
        rows.map(|(_, row)| format!("{row:?}")).collect()
    }

    fn check(&mut self) -> Result {
        let home = self.home;
        let meta = |world: &Self, n: usize| -> Result<_> {
            let meta = world.computers[n].tx.meta().map_err(text)?;
            meta.ok_or_else(|| format!("{n} has no space"))
        };
        let expected = meta(self, home)?;
        for n in self.here() {
            let now = meta(self, n)?;
            if let Some(stop) = &now.stopped {
                return Err(format!("{n} has stopped: {stop:?}"));
            }
            let (has, should) = (
                (now.epoch, now.log_number, now.log_hash),
                (expected.epoch, expected.log_number, expected.log_hash),
            );
            if has != should {
                return Err(format!("{n} has {has:?}, and the home {should:?}"));
            }
            let waiting = self.computers[n].tx.outbox().map_err(text)?;
            if !waiting.is_empty() {
                return Err(format!("{} changes of {n} never counted", waiting.len()));
            }
            if self.rows(n) != self.rows(home) {
                return Err(format!("{n} has other rows than the home"));
            }
        }
        for (&n, &epoch) in &self.removed {
            let keys = self.computers[n].tx.epochs().map_err(text)?;
            if let Some(has) = keys.keys().find(|&&has| has >= epoch) {
                return Err(format!("{n} was removed, but has the key of epoch {has}"));
            }
        }
        self.shelf.tidy(usize::MAX);
        let left = self.shelf.total_pieces();
        // Nobody could tell it that the old names are not needed anymore. It deletes them by itself.
        if left > 0 && !self.has_lost_key {
            return Err(format!("{left} pieces stay on the server"));
        }
        Ok(())
    }

    /// Whether anybody is left who can tell the server something, and knows it.
    fn has_signer(&self) -> bool {
        let can_sign = |n: &usize| {
            let stock = self.computers[*n].stock.as_ref();
            stock.is_some_and(|stock| stock.can_sign)
        };
        self.here().iter().any(can_sign)
    }

    /// Exactly the owners have the key, and the server knows it.
    fn check_signers(&mut self) -> Result {
        let meta = self.computers[self.home].tx.meta().map_err(text)?;
        let server = meta.and_then(|meta| meta.server).ok_or("no server")?;
        let has: BTreeSet<_> = server.copies.keys().copied().collect();
        if has != self.owners {
            return Err(format!(
                "{has:?} can sign, and the owners are {:?}",
                self.owners
            ));
        }
        let seen = self.signers.get(&server.signers[0].key);
        if seen != Some(&server.signers.len()) {
            return Err(format!(
                "the server knows key {seen:?} of {}",
                server.signers.len()
            ));
        }
        let own = [self.computers[self.home].connection];
        for computer in &self.computers {
            let person = &computer.person;
            let list = frt_broker::mailbox::sign_list(
                person,
                &server,
                SpaceTag([1; 32]),
                None,
                &own,
                false,
                1,
            );
            if list.is_some() != self.owners.contains(&person.public()) {
                return Err("the wrong persons can sign".into());
            }
        }
        for n in 0..self.computers.len() {
            self.attack(n)?;
        }
        Ok(())
    }

    /// Nobody asks the server anything when nothing happens, and who is removed asks seldom.
    fn check_silence(&mut self) -> Result {
        for &n in self.removed.keys().collect::<Vec<_>>() {
            self.computers[n].is_on = false;
        }
        for n in 0..self.computers.len() {
            if self.removed.contains_key(&n) {
                self.cut(n);
            }
        }
        let before = self.requests;
        self.run_for(5 * HOUR)?;
        let asked = self.requests - before;
        match asked {
            0 => Ok(()),
            _ => Err(format!("{asked} requests although nothing has happened")),
        }
    }

    /// The owner removes the server. Everybody hears it through the server itself.
    fn end_server(&mut self) -> Result {
        let boss = self.boss()?;
        if !self.decide(boss, &Wish::SetServer { server: None })? {
            return Err("the server could not be removed".into());
        }
        self.note(|| "the server is removed".into());
        self.counts.left += 1;
        self.run_for(HOUR)?;
        for n in self.here() {
            if self.computers[n].mailbox.servers().next().is_some() {
                return Err(format!("{n} still wants to talk to the server"));
            }
            if self.computers[n].tx.mail().map_err(text)?.is_some() {
                return Err(format!("{n} still remembers the server"));
            }
        }
        match self.shelf.total_active_spaces() {
            0 => Ok(()),
            // It deletes that by itself after 30 days.
            _ if self.has_lost_key => Ok(()),
            count => Err(format!("the server still has {count} spaces")),
        }
    }
}

fn seed(rng: &mut Rng) -> [u8; 32] {
    let mut seed = [0; 32];
    for part in seed.chunks_mut(8) {
        part.copy_from_slice(&rng.next().to_le_bytes());
    }
    seed
}

fn computer(n: usize, person: usize, saves: bool, seed: u64) -> Computer {
    let seed32 = |kind: u8, n: usize| [kind + n as u8; 32];
    let connection = ConnectionSecret::from_seed(seed32(100, n)).public();
    Computer {
        person: PersonSecret::from_seed(seed32(10, person)),
        secret: DeviceSecret::from_seed(seed32(50, n)),
        connection,
        tx: Space::new(&SCHEMA),
        session: None,
        mailbox: Mailbox::new(MailRules::default(), seed),
        saves,
        is_on: true,
        has_joined: false,
        at: None,
        stock: None,
        life: 0,
        conn: 0,
        is_connected: false,
        said_at: 0,
        told_at: 0,
        news_at: 0,
        feed: Feed::new(frt_box::ConnectionKey(connection.0)),
        tick_at: None,
        renew: None,
    }
}

fn short(request: &Request) -> String {
    match request {
        Request::Put(put) => format!("Put {:?} {:?} {}", put.tag, put.stream.id, put.number),
        Request::Get(get) => format!("Get {:?} {:?} {}", get.tag, get.stream.id, get.from),
        Request::Register(list) => format!(
            "Register {:?} for {} keys, replaces {:?}",
            list.tag,
            list.keys.len(),
            list.replaces
        ),
        other => format!("{other:?}"),
    }
}

fn short_answer(response: &Response) -> String {
    match response {
        Response::Get(frt_box::GetOutcome::Pieces(pieces)) => {
            let numbers: Vec<_> = pieces.iter().map(|piece| piece.number).collect();
            format!("pieces {numbers:?}")
        }
        Response::Hello(HelloOutcome::Welcome { .. }) => "Welcome".into(),
        other => format!("{other:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everybody_gets_everything_from_the_server_alone() {
        let mut counts = Counts::default();
        for seed in 1..=60 {
            run(seed, &mut counts).unwrap_or_else(|err| panic!("seed {seed}: {err}"));
        }
        assert!(counts.epochs > 0 && counts.left > 0);
    }
}
