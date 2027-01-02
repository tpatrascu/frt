//! The machine of the mailbox with a shelf of the real server, and a clock under our control. Stores
//! are only numbers here. Real ones are in `frt-sim` and in the tests of `frt-broker`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use frt_box::{
    AccountLimits, AccountSecret, ConnectionKey, ConnectionSecret, Contents, HelloOutcome,
    NewsPiece, NextSigner, RegistrationPolicy, Shelf,
};
use frt_sync::crypto::DeviceKey;
use frt_sync::mail::list_number;
use frt_sync::server::{Purpose, Server as Named, SignerLink};

use super::*;

const PLACE: Place = Place {
    database: DatabaseId(1),
    space: 7,
};
const LOG: What = What::Log(1);

fn rules() -> MailRules {
    MailRules {
        spreads: false,
        ..MailRules::default()
    }
}

/// What the stores make the names of the streams from.
fn names(tag: crypto::SpaceTag) -> NamesKey {
    NamesKey::from_bytes(tag.0.map(|byte| byte ^ 0x5a))
}

/// The account, and the keys that sign one after the other.
fn secret(place: usize) -> AccountSecret {
    AccountSecret::from_seed([5 + place as u8; 32])
}

/// With so many keys.
fn server_with(keys: usize) -> Named {
    let signer = |place| {
        let (before, key) = (secret(place - 1), secret(place).public());
        let next = match place {
            1 => NextSigner::first(&before, key),
            _ => NextSigner::after(&before, key),
        };
        SignerLink {
            key: next.key.0,
            sig: crypto::Signature(next.sig.0),
        }
    };
    Named {
        key: ServerKey([8; 32]),
        addresses: vec!["192.0.2.7:4433".into()],
        purpose: Purpose::Mailbox,
        account: secret(0).public().0,
        signers: (1..=keys).map(signer).collect(),
        copies: BTreeMap::new(),
    }
}

fn server() -> Named {
    server_with(1)
}

fn sign(
    server: &Named,
    tag: SpaceTag,
    number: u64,
    keys: Vec<ConnectionKey>,
    replaces: Option<SpaceTag>,
) -> SpaceList {
    sign_any(server, tag, number, keys, replaces, false)
}

fn sign_any(
    server: &Named,
    tag: SpaceTag,
    number: u64,
    keys: Vec<ConnectionKey>,
    replaces: Option<SpaceTag>,
    adds_only: bool,
) -> SpaceList {
    let signers: Vec<_> = (server.signers.iter())
        .map(|link| NextSigner {
            key: AccountKey(link.key),
            sig: frt_box::Signature(link.sig.0),
        })
        .collect();
    let (account, secret) = (AccountKey(server.account), secret(signers.len()));
    SpaceList::sign_as(
        account, signers, &secret, tag, number, keys, replaces, adds_only,
    )
    .unwrap()
}

/// A device whose store has these lines.
struct Device {
    key: ConnectionKey,
    mailbox: Mailbox,
    stock: MailStock,
    is_on: bool,
    /// What its store was given.
    taken: Vec<Vec<u8>>,
    /// Where the server had each of them.
    spots: Vec<Spot>,
    /// Which pieces it was asked for, and after which number.
    loaded: Vec<(What, u64)>,
    /// How much that was when it went over to another name.
    taken_at_change: Option<usize>,
    /// The names that it went over to.
    names: Vec<crypto::SpaceTag>,
    connects: u32,
    closes: u32,
    signed: u32,
    /// Its store believes that it can sign.
    has_wrong_key: bool,
    /// Its pieces also say where they begin.
    says_from: bool,
}

struct World {
    now: u64,
    shelf: Shelf,
    /// What the real server has on disk. Nothing is deleted here.
    contents: Contents,
    devices: Vec<Device>,
    actions: VecDeque<(usize, MailAction)>,
    puts: u32,
    number: u64,
    /// Whoever signs does not know this device.
    hidden: Option<ConnectionKey>,
    /// An epoch begins when the server says for the first time that a number is too low.
    next_tag: Option<crypto::SpaceTag>,
    /// The names in all lists that somebody has signed.
    signed_tags: Vec<crypto::SpaceTag>,
    /// The log gets this last number when a store has nothing to load for the first time.
    next_last: Option<u64>,
    /// So many other things happen before the next piece reaches the server.
    put_waits: u32,
}

impl World {
    /// The first one is the home and can sign.
    fn new(count: usize) -> Self {
        let tag = crypto::SpaceTag([1; 32]);
        let mut shelf = Shelf::new(RegistrationPolicy::default());
        let limits = AccountLimits {
            max_keys_per_space: 1_000,
            ..AccountLimits::default()
        };
        shelf
            .add_account(secret(0).public(), None, limits, 1)
            .unwrap();
        let devices = (0..count).map(|n| {
            let mut seed = [7; 32];
            seed[..8].copy_from_slice(&(n as u64).to_le_bytes());
            let line = |what, is_own| Line {
                what,
                after: 0,
                last: 1,
                is_own,
            };
            Device {
                key: ConnectionSecret::from_seed(seed).public(),
                mailbox: Mailbox::new(rules(), n as u64),
                stock: MailStock {
                    server: server(),
                    is_leaving: false,
                    lacks: 0,
                    can_sign: n == 0,
                    waits_hours: 0,
                    lacks_names: false,
                    tags: vec![tag],
                    at: tag,
                    names: names(tag),
                    lines: vec![line(LOG, n == 0)],
                    members: Hash([1; 32]),
                    memory: vec![],
                },
                is_on: false,
                taken: vec![],
                spots: vec![],
                loaded: vec![],
                taken_at_change: None,
                names: vec![],
                connects: 0,
                closes: 0,
                signed: 0,
                has_wrong_key: false,
                says_from: false,
            }
        });
        Self {
            now: 1_000_000,
            shelf,
            contents: Contents::default(),
            devices: devices.collect(),
            actions: VecDeque::new(),
            puts: 0,
            number: 0,
            hidden: None,
            next_tag: None,
            signed_tags: vec![],
            next_last: None,
            put_waits: 0,
        }
    }

    fn act(&mut self, n: usize, actions: Vec<MailAction>) {
        self.actions
            .extend(actions.into_iter().map(|action| (n, action)));
    }

    fn switch_on(&mut self, n: usize) {
        let (now, device) = (self.now, &mut self.devices[n]);
        device.is_on = true;
        let mut actions = device.mailbox.opened(PLACE.database, now);
        let stock = ToMail::Stock(Box::new(device.stock.clone()));
        actions.extend(device.mailbox.on_store(PLACE, stock, now));
        self.act(n, actions);
    }

    /// Only what its store has saved is there afterwards.
    fn switch_off(&mut self, n: usize) {
        self.devices[n].is_on = false;
        self.devices[n].mailbox = Mailbox::new(rules(), 1_000 + n as u64);
    }

    fn change(&mut self, n: usize, change: impl FnOnce(&mut MailStock)) {
        change(&mut self.devices[n].stock);
        let (now, device) = (self.now, &mut self.devices[n]);
        let stock = ToMail::Stock(Box::new(device.stock.clone()));
        let actions = device.mailbox.on_store(PLACE, stock, now);
        self.act(n, actions);
    }

    /// Everything that happens in this time.
    fn run_for(&mut self, time: u64) {
        let end = self.now + time;
        loop {
            while let Some((n, action)) = self.actions.pop_front() {
                self.on_action(n, action);
            }
            let ticks = self.devices.iter().filter(|device| device.is_on);
            let next = ticks
                .filter_map(|device| device.mailbox.next_tick(self.now))
                .min();
            let Some(next) = next.filter(|&next| next <= end) else {
                break;
            };
            self.now = next;
            for n in 0..self.devices.len() {
                if self.devices[n].is_on {
                    let actions = self.devices[n].mailbox.tick(next);
                    self.act(n, actions);
                }
            }
        }
        self.now = end;
    }

    fn on_action(&mut self, n: usize, action: MailAction) {
        let now = self.now;
        let device = &mut self.devices[n];
        let actions = match action {
            MailAction::Connect { server, .. } => {
                device.connects += 1;
                device.mailbox.connected(server, now)
            }
            MailAction::Close(_) => {
                device.closes += 1;
                vec![]
            }
            MailAction::Ask { ref request, .. }
                if self.put_waits > 0 && matches!(**request, Request::Put(_)) =>
            {
                self.put_waits -= 1;
                self.actions.push_back((n, action));
                return;
            }
            MailAction::Ask { ask, request, .. } => {
                let response = self.serve(n, *request);
                if let Response::Register(RegisterOutcome::Outdated(_)) = response
                    && let Some(tag) = self.next_tag.take()
                {
                    self.change(n, |stock| stock.tags.insert(0, tag));
                }
                self.devices[n].mailbox.answered(ask, response, now)
            }
            MailAction::Tell { said, .. } => match self.store(n, said) {
                Some(said) => {
                    if let ToMail::Piece { piece: None, .. } = said
                        && let Some(last) = self.next_last.take()
                    {
                        self.change(n, |stock| stock.lines[0].last = last);
                    }
                    self.devices[n].mailbox.on_store(PLACE, said, now)
                }
                None => vec![],
            },
            MailAction::Want(_) | MailAction::State { .. } => vec![],
        };
        self.act(n, actions);
    }

    fn store(&mut self, n: usize, said: FromMail) -> Option<ToMail> {
        let keys = self.devices.iter().map(|device| device.key);
        let keys = keys.filter(|key| Some(*key) != self.hidden).collect();
        let device = &mut self.devices[n];
        Some(match said {
            FromMail::Load {
                id,
                what,
                after,
                up_to,
            } => {
                device.loaded.push((what, after));
                let mut lines = device.stock.lines.iter();
                let line = lines.find(|line| line.what == what && line.last > after);
                let last = line.map(|line| line.last.min(up_to));
                let text = |last| match device.says_from {
                    true => format!("{what:?} {after}..{last}").into(),
                    false => format!("{what:?} {last}").into(),
                };
                let piece = last.filter(|&last| last > after);
                ToMail::Piece {
                    id,
                    piece: piece.map(|last| (last, text(last))),
                }
            }
            FromMail::Take { id, spot, bytes } => {
                let later = bytes == b"early";
                if !later {
                    device.taken.push(bytes);
                    device.spots.push(spot);
                }
                ToMail::Taken { id, later }
            }
            FromMail::Sign { id, tag, above, .. } => {
                self.number = (self.number + 1).max(above + 1);
                device.signed += 1;
                self.signed_tags.push(tag);
                let (tag, number) = (SpaceTag(tag.0), self.number);
                let (server, adds_only) = (&device.stock.server, device.stock.lacks > 0);
                let list = sign_any(server, tag, number, keys, None, adds_only);
                let has_key = device.stock.can_sign && !device.has_wrong_key;
                let list = has_key.then(|| Request::Register(list).encode());
                ToMail::List { id, list }
            }
            FromMail::Remember { memory } => {
                device.stock.memory = memory;
                return None;
            }
            FromMail::At { tag } if tag == device.stock.at => return None,
            FromMail::At { tag } => {
                // Nothing of this is under the new name.
                device.taken_at_change = Some(device.taken.len());
                device.names.push(tag);
                (device.stock.at, device.stock.names) = (tag, names(tag));
                device.stock.lines.clear();
                ToMail::Stock(Box::new(device.stock.clone()))
            }
            FromMail::Forget => return None,
        })
    }

    fn serve(&mut self, n: usize, request: Request) -> Response {
        let (now, caller) = (self.now, self.devices[n].key);
        self.shelf.tidy(usize::MAX);
        match request {
            Request::CreateAccount(request) => {
                let ip = [192, 0, 2, 1].into();
                Response::CreateAccount(self.shelf.create_account(request, ip, now).outcome)
            }
            Request::Register(list) => Response::Register(self.shelf.register(list, now).outcome),
            Request::Hello(request) => {
                let address = "192.0.2.9:1".parse().unwrap();
                Response::Hello(self.shelf.hello(caller, request, address, now).outcome)
            }
            Request::List(request) => Response::List(self.shelf.list(caller, request, now).outcome),
            Request::Get(request) => {
                let found = self.shelf.get(caller, request, now).outcome;
                Response::Get(self.contents.read(found))
            }
            Request::Done(request) => Response::Done(self.shelf.done(caller, request, now).outcome),
            Request::Put(request) => {
                self.puts += 1;
                let result = self.shelf.put(caller, request, now);
                self.contents.apply(&result.disk_ops);
                if let Some(notice) = result.notify {
                    let item = notice.item;
                    let piece = NewsPiece {
                        stream: item.stream,
                        number: item.number,
                        size: item.size,
                        bytes: item.bytes.clone(),
                    };
                    for other in 0..self.devices.len() {
                        let device = &mut self.devices[other];
                        if !device.is_on || !notice.recipients.contains(&device.key) {
                            continue;
                        }
                        let pieces = match other == n {
                            true => vec![],
                            false => vec![piece.clone()],
                        };
                        let news = News::Pieces {
                            tag: item.tag,
                            position: item.position,
                            pieces,
                        };
                        let actions = device.mailbox.news(ServerKey([8; 32]), news, now);
                        self.act(other, actions);
                    }
                }
                Response::Put(result.outcome)
            }
        }
    }
}

#[test]
fn what_is_remembered_is_read_back_and_nothing_else() {
    let id = |n| StreamId([n; 32]);
    let memory = Memory {
        tag: Some(SpaceTag([1; 32])),
        position: 9,
        began: 77,
        registered: Some(Hash([2; 32])),
        registered_log: 12,
        is_unsure: true,
        again: Some((3, 12)),
        there: BTreeMap::from([
            (StreamRef::numbered(id(3)), 8),
            (StreamRef::latest(id(4)), 1_800_000_000),
        ]),
    };
    for memory in [memory, Memory::default()] {
        let bytes = memory.encode();
        assert_eq!(Memory::read(&bytes), Some(memory));
        // The list of streams ends where the bytes end.
        let fixed = Memory::default().encode().len();
        for len in 0..bytes.len() {
            let is_whole = len >= fixed && (len - fixed).is_multiple_of(1 + 32 + 8);
            assert_eq!(Memory::read(&bytes[..len]).is_some(), is_whole, "{len}");
        }
    }
    assert_eq!(Memory::decode(b"something else"), Memory::default());
}

/// The home has gone before it could bring the last entry. 300 others have it.
#[test]
fn many_helpers_bring_a_piece_once() {
    let mut world = World::new(300);
    world.switch_on(0);
    world.run_for(MINUTE_MS);
    assert_eq!(world.puts, 1);
    world.devices[0].is_on = false;
    for n in 1..300 {
        world.devices[n].stock.lines[0].last = 2;
        world.switch_on(n);
    }
    world.run_for(2 * MINUTE_MS);
    // Whoever has begun before the news came is not too late, but here nothing takes any time.
    assert_eq!(world.puts, 2);
}

#[test]
fn nobody_connects_without_a_server() {
    let mut world = World::new(1);
    let device = &mut world.devices[0];
    device.is_on = true;
    let mut actions = device.mailbox.opened(PLACE.database, 0);
    actions.extend(device.mailbox.on_store(PLACE, ToMail::Nothing, 0));
    actions.extend(device.mailbox.try_again(1));
    actions.extend(device.mailbox.tick(HOUR_MS));
    assert_eq!(actions, []);
    assert_eq!(device.mailbox.next_tick(HOUR_MS), None);
    assert_eq!(device.mailbox.servers().count(), 0);
}

const HOUR_MS: u64 = 60 * MINUTE_MS;

/// On battery, the connection ends after 5 minutes without news. Then there is a short one every 15
/// minutes, and one at once if this device has something to say.
#[test]
fn a_device_on_battery_connects_only_now_and_then() {
    let mut world = World::new(1);
    let now = world.now;
    world.devices[0].mailbox.set_saving(true, now);
    world.switch_on(0);
    world.run_for(4 * MINUTE_MS);
    let counts = |world: &World| (world.devices[0].connects, world.devices[0].closes);
    assert_eq!(counts(&world), (1, 0));
    world.run_for(2 * MINUTE_MS);
    assert_eq!(counts(&world), (1, 1));
    world.run_for(13 * MINUTE_MS);
    assert_eq!(counts(&world), (1, 1));
    world.run_for(2 * MINUTE_MS);
    assert_eq!(counts(&world), (2, 2));
    world.change(0, |stock| stock.lines[0].last = 2);
    world.run_for(SECOND_MS);
    assert_eq!((counts(&world).0, world.puts), (3, 2));

    // With power, it stays.
    let now = world.now;
    let actions = world.devices[0].mailbox.set_saving(false, now);
    world.act(0, actions);
    let before = counts(&world);
    world.run_for(HOUR_MS);
    assert!(counts(&world).0 <= before.0 + 1);
    assert_eq!(counts(&world).1, before.1);
}

/// It has confirmed nothing and has the pieces of two days, so its positions are as high as before.
#[test]
fn a_server_that_has_lost_everything_gets_all_of_it_again() {
    let mut world = World::new(2);
    world.switch_on(0);
    world.switch_on(1);
    world.run_for(MINUTE_MS);
    assert_eq!(world.puts, 1);
    world.shelf = Shelf::new(RegistrationPolicy {
        open_registration: true,
        ..RegistrationPolicy::default()
    });
    for n in [0, 1] {
        let now = world.now;
        let actions = world.devices[n].mailbox.ended(ServerKey([8; 32]), now);
        world.act(n, actions);
    }
    // Somebody else has filled it up again.
    world.change(1, |stock| {
        stock.lines.push(Line {
            what: What::Contact(DeviceKey([9; 32])),
            after: 0,
            last: 1,
            is_own: true,
        });
    });
    world.run_for(5 * MINUTE_MS);
    assert_eq!(world.puts, 3);
    assert!((world.devices[0].taken.iter()).any(|piece| piece.starts_with(b"Contact")));
}

/// Its positions are as high as before when the device comes back, so they show nothing.
#[test]
fn a_server_that_was_filled_again_meanwhile_still_gets_what_it_has_lost() {
    let mut world = World::new(2);
    world.switch_on(0);
    world.run_for(MINUTE_MS);
    assert_eq!(world.puts, 1);
    world.switch_off(0);

    world.shelf = World::new(0).shelf;
    let keys = world.devices.iter().map(|device| device.key).collect();
    let tag = SpaceTag([1; 32]);
    let list = sign(&server(), tag, 1_000, keys, None);
    world.shelf.register(list, world.now);
    let contact = |n| Line {
        what: What::Contact(DeviceKey([n; 32])),
        after: 0,
        last: 1,
        is_own: true,
    };
    world.devices[1].stock.lines = (1..=5).map(contact).collect();
    world.switch_on(1);
    world.run_for(MINUTE_MS);
    assert_eq!(world.puts, 6);

    world.switch_on(0);
    world.run_for(MINUTE_MS);
    assert_eq!(world.devices[0].taken.len(), 5);
    assert!((world.devices[1].taken.iter()).any(|piece| piece.starts_with(b"Log")));
}

/// The server forgets the old name once everybody has used the new one.
#[test]
fn everything_under_the_old_name_is_fetched_first() {
    let mut world = World::new(2);
    let contact = |n| Line {
        what: What::Contact(DeviceKey([n; 32])),
        after: 0,
        last: 1,
        is_own: true,
    };
    // Both were here before. Then one of them is off.
    world.switch_on(0);
    world.switch_on(1);
    world.run_for(MINUTE_MS);
    world.switch_off(1);
    world.devices[1].taken.clear();
    world.change(0, |stock| stock.lines.extend((1..=5).map(contact)));
    world.run_for(MINUTE_MS);
    world.switch_off(0);
    assert_eq!(world.puts, 6);

    let [old, new] = [1, 2].map(|n| crypto::SpaceTag([n; 32]));
    let keys = world.devices.iter().map(|device| device.key).collect();
    let (name, before) = (SpaceTag(new.0), Some(SpaceTag(old.0)));
    let list = sign(&server(), name, 1_000, keys, before);
    world.shelf.register(list, world.now);
    // Its store knows the new name already, perhaps from somebody else.
    let stock = &mut world.devices[1].stock;
    (stock.tags, stock.lines) = (vec![new, old], vec![]);
    world.switch_on(1);
    world.run_for(MINUTE_MS);
    assert_eq!(world.devices[1].stock.at, new);
    assert_eq!(world.devices[1].taken_at_change, Some(5));
}

/// The key has changed twice before the server heard of the space. Whoever was off meanwhile knows only
/// the oldest name, and the next key is there.
#[test]
fn the_first_list_is_for_the_oldest_name() {
    let mut world = World::new(1);
    let [old, middle, new] = [1, 2, 3].map(|n| crypto::SpaceTag([n; 32]));
    let stock = &mut world.devices[0].stock;
    (stock.tags, stock.at, stock.names) = (vec![new, middle, old], new, names(new));
    world.switch_on(0);
    world.run_for(5 * MINUTE_MS);
    assert_eq!(world.devices[0].names, [old, middle, new]);
}

/// What the store cannot take yet is not confirmed. It gets it again, but not all the time.
#[test]
fn a_piece_that_is_too_early_waits_and_is_not_confirmed() {
    let mut world = World::new(2);
    world.switch_on(0);
    world.switch_on(1);
    world.run_for(MINUTE_MS);
    let tag = SpaceTag([1; 32]);
    let stream = StreamRef::latest(StreamId([3; 32]));
    let early = PutRequest {
        tag,
        stream,
        number: 1,
        bytes: b"early".to_vec(),
    };
    let response = world.serve(0, Request::Put(early));
    assert_eq!(response, Response::Put(PutOutcome::Ok));
    let space = |world: &World| {
        let space = &world.devices[1].mailbox.spaces[&PLACE];
        (space.parked, space.parkings, space.finished)
    };
    let before = space(&world).2;
    world.run_for(HOUR_MS);
    let (parked, times, finished) = space(&world);
    assert_eq!((parked, finished), (1, before));
    assert!((10..20).contains(&times), "{times}");
    // Once the store has something else, it is asked again soon.
    let asked = world.devices[1].mailbox.spaces[&PLACE]
        .parked_until
        .unwrap();
    assert!(asked > world.now + SECOND_MS);
    world.change(1, |stock| stock.lines[0].last = 2);
    let asked = world.devices[1].mailbox.spaces[&PLACE]
        .parked_until
        .unwrap();
    assert_eq!(asked, world.now + SECOND_MS);
}

/// A device that is on a list for the first time gets the log since the last one again.
#[test]
fn whoever_is_new_on_the_list_gets_what_all_others_have_confirmed() {
    let mut world = World::new(3);
    let third = world.devices.pop().unwrap();
    world.switch_on(0);
    world.switch_on(1);
    world.run_for(MINUTE_MS);
    world.change(0, |stock| stock.lines[0].last = 2);
    world.change(1, |stock| stock.lines[0].last = 2);
    world.run_for(2 * MINUTE_MS);
    assert_eq!(world.puts, 2);
    world.shelf.tidy(usize::MAX);
    assert_eq!(world.shelf.total_pieces(), 0, "both have confirmed");

    world.devices.push(third);
    world.change(0, |stock| stock.members = Hash([2; 32]));
    world.devices[2].stock.lines.clear();
    world.switch_on(2);
    world.run_for(MINUTE_MS);
    let taken = &world.devices[2].taken;
    assert_eq!(*taken, [format!("{LOG:?} 2").into_bytes()]);
}

/// The home is off, and the server has nothing yet. If the log began with what is new for the new
/// device, it would look as if everything before that was there too.
#[test]
fn what_is_repeated_for_a_new_device_begins_with_what_the_server_lacks() {
    let mut world = World::new(2);
    let new = world.devices.pop().unwrap();
    let log = |last| Line {
        what: LOG,
        after: 0,
        last,
        is_own: false,
    };
    world.devices[0].stock.lines = vec![log(7)];
    world.switch_on(0);
    world.run_for(SECOND_MS);
    // Others may be faster, so it has not brought the log yet.
    assert_eq!((world.devices[0].loaded.len(), world.puts), (0, 0));
    world.devices.push(new);
    world.change(0, |stock| {
        stock.lines = vec![log(9)];
        stock.members = Hash([2; 32]);
    });
    world.run_for(SECOND_MS);
    assert_eq!(world.devices[0].loaded, [(LOG, 0)]);
    assert_eq!(world.puts, 1);
}

#[test]
fn a_server_that_answers_something_else_is_only_asked_again() {
    let mut world = World::new(1);
    world.switch_on(0);
    world.run_for(MINUTE_MS);
    let device = &mut world.devices[0];
    device.stock.lines[0].last = 3;
    let stock = ToMail::Stock(Box::new(device.stock.clone()));
    let mut actions: VecDeque<_> = device.mailbox.on_store(PLACE, stock, world.now).into();
    let mut asks = 0;
    for _ in 0..200 {
        let Some(action) = actions.pop_front() else {
            break;
        };
        let now = world.now;
        let more = match action {
            MailAction::Ask { ask, .. } => {
                asks += 1;
                let wrong = Response::Hello(HelloOutcome::Unknown);
                world.devices[0].mailbox.answered(ask, wrong, now)
            }
            MailAction::Tell { said, .. } => match world.store(0, said) {
                Some(said) => world.devices[0].mailbox.on_store(PLACE, said, now),
                None => vec![],
            },
            _ => vec![],
        };
        actions.extend(more);
    }
    assert!(actions.is_empty(), "it never stops: {asks}");
    assert!(asks < 10, "{asks}");
    let all: BTreeSet<_> = world.devices[0].mailbox.servers().collect();
    assert_eq!(all.len(), 1);
}

/// The one who has entered the server is off. Whoever is an owner now does the rest, with the next key.
#[test]
fn another_owner_signs_with_the_next_key() {
    let mut world = World::new(3);
    let tag = SpaceTag([1; 32]);
    world.number = 1_000;
    world.switch_on(0);
    world.run_for(MINUTE_MS);
    world.switch_off(0);
    world.number = 0;

    // The same key. They do not know how many lists there were.
    for n in [1, 2] {
        let stock = &mut world.devices[n].stock;
        (stock.can_sign, stock.members) = (true, Hash([2; 32]));
        world.switch_on(n);
    }
    world.run_for(MINUTE_MS);
    assert!(world.devices.iter().all(|device| device.signed <= 3));
    let register = |world: &mut World, server: &Named, number| {
        let list = sign(server, tag, number, vec![], None);
        world.shelf.register(list, world.now).outcome
    };
    let outdated = register(&mut world, &server(), 1_000);
    assert!(matches!(outdated, RegisterOutcome::Outdated(last) if last > 1_000));

    // Another key signs from now on. The one from before could delete everything until then.
    for n in [1, 2] {
        world.change(n, |stock| {
            (stock.server, stock.members) = (server_with(2), Hash([3; 32]));
        });
    }
    world.run_for(MINUTE_MS);
    let refused = register(&mut world, &server(), u64::MAX - 1);
    assert_eq!(refused, RegisterOutcome::Refused);
    let now = world.devices[1].mailbox.spaces[&PLACE].memory.registered;
    assert_eq!(now, Some(Hash([3; 32])));
}

/// An owner has got something else instead of the key. It asks again, but not all the time.
#[test]
fn whoever_cannot_sign_does_not_ask_all_the_time() {
    let mut world = World::new(2);
    world.devices[0].has_wrong_key = true;
    world.switch_on(0);
    world.run_for(30 * MINUTE_MS);
    let asked = world.devices[0].signed;
    assert!((1..=8).contains(&asked), "{asked}");
    // And everybody else can go on without it.
    world.devices[1].stock.can_sign = true;
    world.switch_on(1);
    world.run_for(20 * MINUTE_MS);
    assert!(
        world
            .shelf
            .hello(
                world.devices[0].key,
                HelloRequest {
                    tag: SpaceTag([1; 32])
                },
                "192.0.2.9:1".parse().unwrap(),
                world.now
            )
            .outcome
            != HelloOutcome::Unknown
    );
}

/// Somebody who had the key has spoiled the name, or has deleted everything. Then the next server can be
/// entered at once.
#[test]
fn a_server_that_refuses_the_last_list_is_forgotten() {
    let mut world = World::new(1);
    world.switch_on(0);
    world.run_for(MINUTE_MS);
    let keys = vec![world.devices[0].key];
    let (name, before) = (SpaceTag([9; 32]), Some(SpaceTag([1; 32])));
    let list = sign(&server(), name, 1_000, keys, before);
    assert_eq!(
        world.shelf.register(list, world.now).outcome,
        RegisterOutcome::Ok
    );
    world.change(0, |stock| {
        (stock.is_leaving, stock.lines) = (true, vec![]);
    });
    world.run_for(MINUTE_MS);
    assert!(world.devices[0].mailbox.spaces.is_empty());
}

/// Ana has removed somebody, and the home is off. What she brings next can be used only after the home
/// has confirmed that, so Bob has less of her than the server.
#[test]
fn what_the_server_has_already_is_brought_once_at_most() {
    let mut world = World::new(3);
    let tag = SpaceTag([1; 32]);
    world.switch_on(0);
    world.run_for(MINUTE_MS);
    world.switch_off(0);
    let changes = What::Changes(DeviceKey([8; 32]));
    world.devices[2].stock.lines.push(Line {
        what: changes,
        after: 0,
        last: 3,
        is_own: false,
    });
    let put = Request::Put(PutRequest {
        tag,
        stream: stream(&names(crypto::SpaceTag(tag.0)), changes),
        number: 5,
        bytes: b"early".to_vec(),
    });
    let put = world.serve(1, put);
    assert_eq!(put, Response::Put(PutOutcome::Ok));
    world.puts = 0;
    world.switch_on(2);
    world.run_for(30 * MINUTE_MS);
    assert!(world.puts <= 2, "{}", world.puts);
}

/// The store cannot decrypt a piece without that, whether the device has fetched it or it came with the
/// news.
#[test]
fn the_store_hears_where_a_piece_was() {
    let mut world = World::new(2);
    world.devices[1].stock.lines.clear();
    world.switch_on(0);
    world.run_for(MINUTE_MS);
    world.switch_on(1);
    world.run_for(MINUTE_MS);
    world.change(0, |stock| stock.lines[0].last = 2);
    world.run_for(MINUTE_MS);
    let tag = crypto::SpaceTag([1; 32]);
    let spot = |number| Spot {
        tag,
        stream: names(tag).name(LOG),
        number,
    };
    assert_eq!(world.devices[1].spots, [spot(1), spot(2)]);
}

/// The home has brought entry after entry, and one of the devices on the list was off. Then a new device
/// needs them from the beginning, and the server refuses a longer piece with the number of another one.
#[test]
fn a_new_device_gets_the_whole_log_although_the_last_part_is_there() {
    let mut world = World::new(3);
    world.devices[0].says_from = true;
    let late = world.devices[2].key;
    world.hidden = Some(late);
    world.switch_on(0);
    world.run_for(MINUTE_MS);
    world.switch_on(1);
    world.run_for(MINUTE_MS);
    // The server deletes what comes until now.
    world.change(0, |stock| stock.lines[0].last = 4);
    world.run_for(MINUTE_MS);
    world.switch_off(1);
    for last in [5, 6, 7] {
        world.change(0, |stock| stock.lines[0].last = last);
        world.run_for(SECOND_MS);
    }

    world.hidden = None;
    world.devices[0]
        .mailbox
        .spaces
        .get_mut(&PLACE)
        .unwrap()
        .memory
        .registered_log = 2;
    world.change(0, |stock| stock.members = Hash([2; 32]));
    world.run_for(MINUTE_MS);
    world.switch_on(2);
    world.run_for(MINUTE_MS);
    let taken: BTreeSet<_> = world.devices[2].taken.iter().cloned().collect();
    let all = ["2..4", "4..5", "5..6", "6..7"].map(|part| format!("{LOG:?} {part}").into_bytes());
    assert_eq!(taken, BTreeSet::from(all));
    assert_eq!(world.devices[0].mailbox.spaces[&PLACE].memory.again, None);
}

/// Bob has joined as an owner while Ana was off. He does not know whether the server has an older name,
/// which others still need.
#[test]
fn an_owner_who_has_just_joined_leaves_the_first_list_to_others() {
    let hour = 60 * MINUTE_MS;
    let mut world = World::new(2);
    (
        world.devices[1].stock.can_sign,
        world.devices[1].stock.waits_hours,
    ) = (true, 24);
    world.switch_on(1);
    world.run_for(23 * hour);
    assert_eq!(
        (world.devices[1].signed, world.shelf.total_active_spaces()),
        (0, 0)
    );
    // Nobody else has come.
    world.change(1, |stock| stock.waits_hours = 1);
    world.run_for(2 * hour);
    assert_eq!(world.shelf.total_active_spaces(), 1);

    // If the server has known him, he does not have to wait.
    let mut world = World::new(2);
    (
        world.devices[1].stock.can_sign,
        world.devices[1].stock.waits_hours,
    ) = (true, 24);
    world.switch_on(0);
    world.switch_on(1);
    world.run_for(MINUTE_MS);
    world.switch_off(0);
    world.change(1, |stock| stock.members = Hash([2; 32]));
    world.run_for(MINUTE_MS);
    assert!(world.devices[1].signed > 0);
}

/// Bob was off, and does not know that Eva has come. He must not take her off the list again.
#[test]
fn whoever_knows_less_waits_until_they_know_as_much() {
    let mut world = World::new(3);
    for n in [0, 1] {
        world.devices[n].stock.can_sign = true;
    }
    world.number = list_number(9, 0);
    world.switch_on(0);
    world.switch_on(2);
    world.run_for(MINUTE_MS);
    let has_eva = |world: &World| {
        let tag = SpaceTag([1; 32]);
        world
            .shelf
            .authorize_tag(world.devices[2].key, tag)
            .is_some()
    };
    assert!(has_eva(&world));
    world.switch_off(0);

    (world.number, world.hidden) = (list_number(7, 0), Some(world.devices[2].key));
    world.devices[1].stock.members = Hash([2; 32]);
    world.switch_on(1);
    world.run_for(5 * MINUTE_MS);
    assert_eq!(world.devices[1].signed, 1);
    assert!(has_eva(&world));
    // Now he hears of her, and does not have to wait any longer.
    (world.number, world.hidden) = (list_number(9, 0), None);
    world.change(1, |stock| stock.members = Hash([3; 32]));
    world.run_for(MINUTE_MS);
    let now = world.devices[1].mailbox.spaces[&PLACE].memory.registered;
    assert_eq!(now, Some(Hash([3; 32])));
    assert!(has_eva(&world));
}

/// Somebody had the key and has signed a list with a number that nobody reaches.
#[test]
fn a_number_that_is_much_too_high_helps_only_for_some_minutes() {
    let mut world = World::new(2);
    let keys = vec![world.devices[1].key];
    let list = sign(&server(), SpaceTag([1; 32]), 1 << 60, keys, None);
    assert_eq!(
        world.shelf.register(list, world.now).outcome,
        RegisterOutcome::Ok
    );
    world.switch_on(0);
    world.run_for(MINUTE_MS);
    assert_eq!(
        world.devices[0].mailbox.spaces[&PLACE].memory.registered,
        None
    );
    world.run_for(25 * MINUTE_MS);
    let now = world.devices[0].mailbox.spaces[&PLACE].memory.registered;
    assert_eq!(now, Some(Hash([1; 32])));
}

/// Bob has known for long that Eva belongs to the space, but not her connection. Ana has put her on the
/// list for the next name.
#[test]
fn whoever_finds_the_next_name_does_not_throw_others_off_it() {
    let mut world = World::new(3);
    let (old, new) = ([1; 32], [2; 32]);
    (
        world.devices[1].stock.can_sign,
        world.devices[1].stock.lacks,
    ) = (true, 1);
    world.switch_on(0);
    world.run_for(MINUTE_MS);
    world.switch_on(1);
    world.run_for(MINUTE_MS);
    let tags = || [new, old].map(crypto::SpaceTag).to_vec();
    world.change(0, |stock| stock.tags = tags());
    world.run_for(MINUTE_MS);
    let eva = world.devices[2].key;
    let has_eva = |world: &World| world.shelf.authorize_tag(eva, SpaceTag(new)).is_some();
    assert!(has_eva(&world));
    world.switch_off(0);

    world.hidden = Some(eva);
    let space = world.devices[1].mailbox.spaces.get_mut(&PLACE).unwrap();
    space.knows_at = 0;
    let last = crypto::SpaceTag([3; 32]);
    world.change(1, |stock| stock.tags = [vec![last], tags()].concat());
    world.run_for(15 * MINUTE_MS);
    assert_eq!(world.devices[1].names, [crypto::SpaceTag(new)]);
    assert!(has_eva(&world));
    // She would not be on the list for the name after that. If she brings nothing, it goes on without her.
    assert!(!world.signed_tags.contains(&last));
    world.run_for(15 * MINUTE_MS);
    assert!(world.signed_tags.contains(&last));
    assert!(has_eva(&world));
}

/// Ana has put Eva on the list. Bob does not know Eva's connection, and has to tell the server about somebody
/// else.
#[test]
fn whoever_lacks_a_connection_adds_others_at_once_and_takes_nobody_off() {
    let mut world = World::new(3);
    let tag = SpaceTag([1; 32]);
    world.switch_on(0);
    world.run_for(MINUTE_MS);
    world.switch_off(0);
    let eva = world.devices[2].key;
    world.hidden = Some(eva);
    let stock = &mut world.devices[1].stock;
    (stock.can_sign, stock.lacks, stock.members) = (true, 1, Hash([2; 32]));
    world.switch_on(1);
    world.run_for(MINUTE_MS);
    assert_eq!(world.devices[1].signed, 1);
    let now = world.devices[1].mailbox.spaces[&PLACE].memory.registered;
    assert_eq!(now, Some(Hash([2; 32])));
    assert!(world.shelf.authorize_tag(eva, tag).is_some());
}

/// Two owners tell the server about the space at the same time, and then one of them removes somebody. The
/// devices that were off need the new key under the old name.
#[test]
fn a_removal_during_the_first_list_does_not_skip_the_old_name() {
    let mut world = World::new(2);
    let (old, new) = ([1; 32], [2; 32]);
    world.number = 1;
    let list = sign(
        &server(),
        SpaceTag(old),
        5,
        vec![world.devices[1].key],
        None,
    );
    assert_eq!(
        world.shelf.register(list, world.now).outcome,
        RegisterOutcome::Ok
    );
    world.next_tag = Some(crypto::SpaceTag(new));
    world.switch_on(0);
    world.run_for(MINUTE_MS);
    assert_eq!(world.next_tag, None);
    let signed: Vec<_> = (world.signed_tags.iter()).map(|tag| tag.0).collect();
    assert_eq!(signed[..2], [old, old]);
    assert_eq!(signed.last(), Some(&new));
}

/// Bob has joined after a removal. Somebody who was off looks for the space by its older name.
#[test]
fn whoever_lacks_older_names_leaves_the_first_list_to_others() {
    let mut world = World::new(2);
    let (old, new) = ([1; 32], [2; 32]);
    for device in &mut world.devices {
        device.stock.can_sign = true;
        let tag = crypto::SpaceTag(new);
        (device.stock.tags, device.stock.at) = (vec![tag], tag);
        device.stock.names = names(tag);
    }
    world.devices[0].stock.tags.push(crypto::SpaceTag(old));
    world.devices[1].stock.lacks_names = true;
    world.switch_on(1);
    world.run_for(MINUTE_MS);
    assert!(world.signed_tags.is_empty());
    world.switch_on(0);
    world.run_for(MINUTE_MS);
    assert_eq!(world.signed_tags[0], crypto::SpaceTag(old));
    assert_eq!(world.signed_tags.last(), Some(&crypto::SpaceTag(new)));

    // Also if the server has forgotten it. Alone, he does it after some minutes.
    world.switch_off(0);
    world.shelf = Shelf::new(RegistrationPolicy {
        open_registration: true,
        ..RegistrationPolicy::default()
    });
    let before = world.signed_tags.len();
    let now = world.now;
    let actions = world.devices[1].mailbox.ended(ServerKey([8; 32]), now);
    world.act(1, actions);
    world.run_for(15 * MINUTE_MS);
    assert_eq!(world.signed_tags.len(), before);
    world.run_for(25 * MINUTE_MS);
    assert!(world.signed_tags.len() > before);
}

/// The last message before the connection ends is still on its way when the charger is plugged in.
#[test]
fn a_connection_that_was_about_to_end_goes_on_with_power() {
    let mut world = World::new(1);
    let now = world.now;
    world.devices[0].mailbox.set_saving(true, now);
    world.switch_on(0);
    world.run_for(MINUTE_MS);
    let servers = &mut world.devices[0].mailbox.servers;
    servers.get_mut(&ServerKey([8; 32])).unwrap().is_closing = true;
    let now = world.now;
    let actions = world.devices[0].mailbox.set_saving(false, now);
    world.act(0, actions);
    let before = world.puts;
    world.change(0, |stock| stock.lines[0].last = 2);
    world.run_for(MINUTE_MS);
    assert_eq!(world.puts, before + 1);
}

/// The server has all that a new device needs. While the home finds that out, another entry comes.
#[test]
fn an_entry_that_comes_while_the_log_is_repeated_is_brought_too() {
    let mut world = World::new(3);
    world.devices[0].says_from = true;
    world.hidden = Some(world.devices[2].key);
    world.switch_on(0);
    world.run_for(MINUTE_MS);
    for last in [3, 4] {
        world.change(0, |stock| stock.lines[0].last = last);
        world.run_for(SECOND_MS);
    }
    world.hidden = None;
    let space = world.devices[0].mailbox.spaces.get_mut(&PLACE).unwrap();
    space.memory.registered_log = 2;
    world.next_last = Some(5);
    world.change(0, |stock| stock.members = Hash([2; 32]));
    world.run_for(MINUTE_MS);
    assert_eq!(world.next_last, None);
    world.switch_on(2);
    world.run_for(MINUTE_MS);
    let last = format!("{LOG:?} 4..5").into_bytes();
    assert!(world.devices[2].taken.contains(&last));
}

/// Ana and Bob are on the list, and have all of the log. Eva needs it from the beginning.
fn with_late_eva() -> World {
    let mut world = World::new(3);
    world.devices[0].says_from = true;
    world.devices[1].stock.can_sign = true;
    world.hidden = Some(world.devices[2].key);
    world.switch_on(0);
    world.switch_on(1);
    world.run_for(MINUTE_MS);
    world.change(0, |stock| stock.lines[0].last = 3);
    world.run_for(5 * MINUTE_MS);
    let space = world.devices[0].mailbox.spaces.get_mut(&PLACE).unwrap();
    space.memory.registered_log = 0;
    world.hidden = None;
    world
}

/// The home has just brought the end of the log when the server takes the list with a new device.
#[test]
fn a_piece_that_was_on_its_way_does_not_count_as_the_whole_log() {
    let mut world = with_late_eva();
    world.put_waits = 6;
    world.change(0, |stock| {
        stock.lines[0].last = 4;
        stock.members = Hash([2; 32]);
    });
    world.run_for(MINUTE_MS);
    assert_eq!(world.put_waits, 0);
    world.switch_on(2);
    world.run_for(MINUTE_MS);
    let first = format!("{LOG:?} 0..3").into_bytes();
    assert!(world.devices[2].taken.contains(&first));
}

/// Bob was faster with the list, so that of Ana, who is the home, says nothing new to the server.
#[test]
fn the_home_repeats_the_log_although_another_owner_has_added_the_device() {
    let mut world = with_late_eva();
    world.change(1, |stock| stock.members = Hash([2; 32]));
    world.run_for(MINUTE_MS);
    let has_eva = |world: &World| {
        let tag = SpaceTag([1; 32]);
        (world.shelf.authorize_tag(world.devices[2].key, tag)).is_some()
    };
    assert!(has_eva(&world));
    world.change(0, |stock| stock.members = Hash([2; 32]));
    world.run_for(MINUTE_MS);
    world.switch_on(2);
    world.run_for(MINUTE_MS);
    let all = format!("{LOG:?} 0..3").into_bytes();
    assert!(world.devices[2].taken.contains(&all));
}

/// The server does not take a key for somebody who is not on the list yet.
#[test]
fn a_key_that_was_refused_is_brought_again_after_the_next_list() {
    let mut world = with_late_eva();
    world.hidden = Some(world.devices[2].key);
    let eva = ConnectionKey(world.devices[2].key.0);
    let key = What::Key(crypto::ConnectionKey(eva.0));
    world.change(1, |stock| {
        stock.lines.push(Line {
            what: key,
            after: 0,
            last: 1,
            is_own: true,
        });
    });
    world.run_for(MINUTE_MS);
    world.hidden = None;
    world.change(0, |stock| stock.members = Hash([2; 32]));
    world.run_for(MINUTE_MS);
    world.change(1, |stock| stock.members = Hash([2; 32]));
    world.run_for(MINUTE_MS);
    world.switch_on(2);
    world.run_for(MINUTE_MS);
    let its = format!("{key:?} 1").into_bytes();
    assert!(world.devices[2].taken.contains(&its));
}
