//! The machine of the mailbox with a shelf of the real server, and a clock under our control. Stores
//! are only numbers here. Real ones are in `frt-sim` and in the tests of `frt-broker`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use frt_box::{
    AccountLimits, AccountSecret, ConnectionKey, ConnectionSecret, HelloOutcome, NewsPiece,
    RegistrationPolicy, Shelf,
};
use frt_sync::crypto::{DeviceKey, PersonSecret};
use frt_sync::server::{Purpose, SealedAccount, Server as Named};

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

fn server() -> Named {
    let key = ServerKey([8; 32]);
    let person = PersonSecret::from_seed([1; 32]);
    Named {
        key,
        addresses: vec!["192.0.2.7:4433".into()],
        purpose: Purpose::Mailbox,
        account: SealedAccount::seal(&person, key, &[5; 32]).unwrap(),
    }
}

/// A device whose store has these lines.
struct Device {
    key: ConnectionKey,
    mailbox: Mailbox,
    stock: MailStock,
    is_on: bool,
    /// What its store was given.
    taken: Vec<Vec<u8>>,
    /// Which pieces it was asked for, and after which number.
    loaded: Vec<(What, u64)>,
    /// How much that was when it went over to another name.
    taken_at_change: Option<usize>,
    /// The names that it went over to.
    names: Vec<crypto::SpaceTag>,
    connects: u32,
    closes: u32,
}

struct World {
    now: u64,
    shelf: Shelf,
    account: AccountSecret,
    devices: Vec<Device>,
    actions: VecDeque<(usize, MailAction)>,
    puts: u32,
    number: u64,
}

impl World {
    /// The first one is the home and has the account.
    fn new(count: usize) -> Self {
        let tag = crypto::SpaceTag([1; 32]);
        let account = AccountSecret::from_seed([5; 32]);
        let mut shelf = Shelf::new(RegistrationPolicy::default());
        let limits = AccountLimits {
            max_keys_per_space: 1_000,
            ..AccountLimits::default()
        };
        shelf
            .add_account(account.public(), None, limits, 1)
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
                    tags: vec![tag],
                    at: tag,
                    lines: vec![line(LOG, n == 0)],
                    members: Hash([1; 32]),
                    memory: vec![],
                },
                is_on: false,
                taken: vec![],
                loaded: vec![],
                taken_at_change: None,
                names: vec![],
                connects: 0,
                closes: 0,
            }
        });
        Self {
            now: 1_000_000,
            shelf,
            account,
            devices: devices.collect(),
            actions: VecDeque::new(),
            puts: 0,
            number: 0,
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
            MailAction::Ask { ask, request, .. } => {
                let response = self.serve(n, *request);
                self.devices[n].mailbox.answered(ask, response, now)
            }
            MailAction::Tell { said, .. } => match self.store(n, said) {
                Some(said) => self.devices[n].mailbox.on_store(PLACE, said, now),
                None => vec![],
            },
            MailAction::Want(_) | MailAction::State { .. } => vec![],
        };
        self.act(n, actions);
    }

    fn store(&mut self, n: usize, said: FromMail) -> Option<ToMail> {
        let keys = self.devices.iter().map(|device| device.key).collect();
        let device = &mut self.devices[n];
        Some(match said {
            FromMail::Load { id, what, after } => {
                device.loaded.push((what, after));
                let mut lines = device.stock.lines.iter();
                let line = lines.find(|line| line.what == what && line.last > after);
                let piece = line.map(|line| (line.last, format!("{what:?} {}", line.last).into()));
                ToMail::Piece { id, piece }
            }
            FromMail::Take { id, bytes, .. } => {
                let later = bytes == b"early";
                if !later {
                    device.taken.push(bytes);
                }
                ToMail::Taken { id, later }
            }
            FromMail::Sign { id, tag, .. } => {
                self.number += 1;
                let list = (n == 0).then(|| {
                    SpaceList::sign(&self.account, SpaceTag(tag.0), self.number, keys, None)
                });
                let list = list.map(|list| Request::Register(list.unwrap()).encode());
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
                device.stock.at = tag;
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
            Request::Get(request) => Response::Get(self.shelf.get(caller, request, now).outcome),
            Request::Done(request) => Response::Done(self.shelf.done(caller, request, now).outcome),
            Request::Put(request) => {
                self.puts += 1;
                let result = self.shelf.put(caller, request, now);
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
        has_account: Some(true),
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
    let list = SpaceList::sign(&world.account, tag, 1_000, keys, None).unwrap();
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
    let list = SpaceList::sign(&world.account, name, 1_000, keys, before).unwrap();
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
    (stock.tags, stock.at) = (vec![new, middle, old], new);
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
