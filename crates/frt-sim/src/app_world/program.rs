//! A random test, and playing it against the model.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Mutex;
use std::time::Duration;

use frt_test::{Device, Reason, Role, Test};

use super::Counts;
use super::model::{Action, Failed, Tables, tables, with_look};
use super::order::{self, Item, Past, Seen};
use crate::rng::Rng;

/// Devices have the numbers in which they come. If there are fewer, the numbers begin again, so each
/// list of events is a test.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Run { device: usize, action: Action },
    Disconnect(usize),
    Connect(usize),
    Stop(usize),
    Start(usize),
    Wait(u64),
    Settle,
    Invite { can_write: bool },
    SetRole { device: usize, can_write: bool },
}

#[derive(Debug, Clone)]
pub struct Program {
    /// Ana or Bob.
    pub home: usize,
    pub events: Vec<Event>,
}

const PEOPLE: [&str; 4] = ["Ana", "Bob", "Cem", "Dana"];

impl Program {
    pub fn random(rng: &mut Rng) -> Self {
        let mut events = Vec::new();
        let count = 6 + rng.below(30);
        // Joining at different moments, or all at the beginning.
        let more = rng.below(3);
        let mut joins: Vec<_> = (0..more).map(|_| rng.below(count)).collect();
        if rng.percent(40) {
            joins.fill(0);
        }
        let devices = 2 + more;
        // Most conflicts need rows that everybody knows.
        if rng.percent(75) {
            events.extend(Action::first_rows(rng).map(|action| Event::Run { device: 0, action }));
            events.push(Event::Settle);
        }
        // Some runs have many commands at once, and others wait often.
        let waits = [2, 8, 20][rng.below(3)];
        for at in 0..count {
            for _ in joins.iter().filter(|join| **join == at) {
                let can_write = rng.percent(80);
                events.push(Event::Invite { can_write });
            }
            let device = rng.below(devices);
            events.push(match rng.below(100) {
                0..5 => Event::Disconnect(device),
                5..11 => Event::Connect(device),
                11..14 => Event::Stop(device),
                14..18 => Event::Start(device),
                18..21 => {
                    let can_write = rng.percent(60);
                    Event::SetRole { device, can_write }
                }
                21..26 => Event::Settle,
                other if other < 26 + waits => {
                    let size = 1 << rng.below(15);
                    Event::Wait(1 + rng.below(size) as u64)
                }
                // Two devices do the same before they hear of each other, and both cannot count.
                89..95 => {
                    let other = (device + 1 + rng.below(devices - 1)) % devices;
                    let (name, id) = (rng.below(3) as u8, 1 + rng.below(3) as u64);
                    let points = 1_500_000_000;
                    let is_name = rng.percent(50);
                    for (device, person) in [(device, 1), (other, 2)] {
                        let all = match is_name {
                            true => vec![
                                Action::DropName { person },
                                Action::TakeName { person, name },
                            ],
                            false => vec![Action::Add { id, points }],
                        };
                        let run = |action| Event::Run { device, action };
                        events.extend(all.into_iter().map(run));
                    }
                    continue;
                }
                // Somebody begins something and ends it, and others can disturb that.
                95.. => {
                    let id = 1 + rng.below(3) as u64;
                    let all = [
                        Action::Claim { id },
                        Action::Finish { id },
                        Action::CleanUp { id },
                    ];
                    events.extend(all.map(|action| Event::Run { device, action }));
                    continue;
                }
                _ => Event::Run {
                    device,
                    action: Action::random(rng),
                },
            });
        }
        let home = rng.below(2);
        Self { home, events }
    }

    pub fn home(&self) -> &'static str {
        PEOPLE[self.home]
    }
}

impl Action {
    fn first_rows(rng: &mut Rng) -> [Self; 5] {
        let mut points = || rng.percent(85).then(|| rng.below(5) as i32);
        let points = [points(), points(), points()];
        let task = |no: usize| Self::Create {
            id: no as u64 + 1,
            title: no as u8,
            points: points[no],
        };
        let name = |no: u8| Self::TakeName {
            person: no.into(),
            name: no,
        };
        [task(0), task(1), task(2), name(1), name(2)]
    }

    /// Few rows and few values, so that people disturb each other.
    fn random(rng: &mut Rng) -> Self {
        let id = 1 + rng.below(3) as u64;
        let person = 1 + rng.below(3) as u64;
        let text = rng.below(3) as u8;
        let points = match rng.below(12) {
            // Two of them are too much.
            0..3 => 1_500_000_000,
            3 => -1_500_000_000,
            _ => rng.below(9) as i64 - 4,
        };
        match rng.below(20) {
            0..2 => Self::Create {
                id,
                title: text,
                points: rng.percent(80).then_some(points as i32),
            },
            2..5 => Self::Claim { id },
            5 => Self::Rename { id, title: text },
            6..8 => Self::Add { id, points },
            8..10 => Self::Shift {
                from: id,
                to: 1 + rng.below(3) as u64,
                points,
            },
            10..12 => Self::Finish { id },
            12..14 => Self::CleanUp { id },
            14..16 => Self::TakeName { person, name: text },
            16..18 => Self::DropName { person },
            _ => Self::Assign { id, person },
        }
    }
}

/// Everything that rules can also reach.
struct World {
    devices: RefCell<Vec<Device>>,
    /// The test has disconnected or stopped it.
    apart: RefCell<Vec<bool>>,
    past: RefCell<Past>,
}

impl World {
    /// Note what a device shows now.
    fn saw(&self, no: usize, rows: Tables, can_write: Option<bool>, confirmed: Option<usize>) {
        let mut past = self.past.borrow_mut();
        let device = &mut past.devices[no];
        let seen = Seen {
            rows,
            own: device.items.len(),
            confirmed,
            can_write,
        };
        let last = device.seen.last();
        if self.apart.borrow()[no]
            && let Some(last) = last.filter(|last| last.own == seen.own)
        {
            assert_eq!(
                last.rows, seen.rows,
                "device {no} is not connected, but shows something new"
            );
        }
        let is_new = |last: &Seen| last.own != seen.own || last.rows != seen.rows;
        if can_write.is_some() || confirmed.is_some() || last.is_none_or(is_new) {
            device.seen.push(seen);
        }
    }

    fn look(&self, no: usize) {
        let device = self.devices.borrow()[no].clone();
        if device.is_running() {
            self.saw(no, tables(&device), None, None);
        }
    }

    fn look_at_all(&self) {
        (0..self.devices.borrow().len()).for_each(|no| self.look(no));
    }

    /// An item of a device, and what it shows since then.
    fn add(&self, no: usize, item: Item) {
        self.past.borrow_mut().devices[no].items.push(item);
        self.look(no);
    }
}

struct Player<'a> {
    t: &'a mut Test,
    world: Rc<World>,
    home: usize,
    /// The role of each device, as the home knows it.
    can_write: Vec<bool>,
    connected: Vec<bool>,
    /// How far the clock of each device is ahead of the first one.
    ahead: Vec<i64>,
    counts: Option<&'a Mutex<Counts>>,
}

/// Play a program as a test. It fails if the model disagrees.
pub fn play(t: &mut Test, program: &Program, counts: Option<&Mutex<Counts>>) {
    let (ana, bob) = t.two_devices("Project X");
    let from_start = || order::Device {
        from_start: true,
        ..order::Device::default()
    };
    let world = Rc::new(World {
        devices: vec![ana, bob].into(),
        apart: vec![false; 2].into(),
        past: RefCell::new(Past {
            home: program.home,
            devices: vec![from_start(), from_start()],
        }),
    });
    let mut player = Player {
        t,
        world: Rc::clone(&world),
        home: program.home,
        can_write: vec![true; 2],
        connected: vec![true; 2],
        ahead: Vec::new(),
        counts,
    };
    player.ahead = player.clocks();
    world.look_at_all();
    let rule = Rc::clone(&world);
    player.t.always(move || {
        rule.look_at_all();
    });
    for event in &program.events {
        player.event(event);
        assert_eq!(
            player.clocks(),
            player.ahead,
            "a clock has gone wrong at {event:?}"
        );
    }
    player.end();
}

impl Player<'_> {
    fn count(&self, name: &'static str, count: u64) {
        if let Some(counts) = self.counts {
            counts.lock().expect("nobody has panicked").add(name, count);
        }
    }

    fn device(&self, no: usize) -> Device {
        self.world.devices.borrow()[no].clone()
    }

    fn clocks(&self) -> Vec<i64> {
        let devices = self.world.devices.borrow();
        let first = devices[0].now().0;
        devices
            .iter()
            .map(|device| device.now().0 - first)
            .collect()
    }

    fn renew_apart(&self, no: usize) {
        // The last messages before it can have changed something.
        self.world.look(no);
        let is_apart = !self.connected[no] || !self.device(no).is_running();
        self.world.apart.borrow_mut()[no] = is_apart;
    }

    fn event(&mut self, event: &Event) {
        let count = self.world.devices.borrow().len();
        match event {
            Event::Run { device, action } => self.run(device % count, action),
            Event::Disconnect(device) => {
                let no = device % count;
                if self.connected[no] {
                    self.t.disconnect(&self.device(no));
                    self.connected[no] = false;
                    self.renew_apart(no);
                    self.count("devices disconnected", 1);
                }
            }
            Event::Connect(device) => self.connect(device % count),
            Event::Stop(device) => {
                let no = device % count;
                if self.device(no).is_running() {
                    self.t.stop(&self.device(no));
                    self.renew_apart(no);
                    self.count("devices stopped", 1);
                }
            }
            Event::Start(device) => self.start(device % count),
            Event::Wait(ms) => {
                let before = self.device(0).now().0;
                self.t.wait(Duration::from_millis(*ms));
                let passed = self.device(0).now().0 - before;
                assert_eq!(passed, *ms as i64 * 1_000, "another time has passed");
            }
            Event::Settle => self.settle(),
            Event::Invite { can_write } => self.invite(*can_write),
            Event::SetRole { device, can_write } => self.set_role(device % count, *can_write),
        }
    }

    fn connect(&mut self, no: usize) {
        if !self.connected[no] {
            // Time can pass before.
            self.t.connect(&self.device(no));
            self.connected[no] = true;
            self.renew_apart(no);
        }
    }

    fn start(&mut self, no: usize) {
        if !self.device(no).is_running() {
            self.t.start(&self.device(no));
            // The rows are still those from before.
            self.renew_apart(no);
        }
    }

    fn invite(&mut self, can_write: bool) {
        let no = self.world.devices.borrow().len();
        let home = self.device(self.home);
        if no == PEOPLE.len() || !home.is_running() {
            return;
        }
        let role = if can_write {
            Role::Writer
        } else {
            Role::Reader
        };
        let device = self.t.invite(home.space, PEOPLE[no], role);
        self.world.devices.borrow_mut().push(device);
        self.world.apart.borrow_mut().push(false);
        self.world
            .past
            .borrow_mut()
            .devices
            .push(order::Device::default());
        self.can_write.push(can_write);
        self.connected.push(true);
        self.ahead = self.clocks();
        let device = no;
        self.world.add(self.home, Item::Role { device, can_write });
        self.world.look(no);
        self.count("devices that joined", 1);
    }

    fn set_role(&mut self, no: usize, can_write: bool) {
        let home = self.device(self.home);
        if no == self.home || self.can_write[no] == can_write || !home.is_running() {
            return;
        }
        let role = if can_write {
            Role::Writer
        } else {
            Role::Reader
        };
        self.t.set_role(home.space, &self.device(no), role);
        self.can_write[no] = can_write;
        let device = no;
        self.world.add(self.home, Item::Role { device, can_write });
        self.count("roles changed", 1);
    }

    fn run(&mut self, no: usize, action: &Action) {
        let device = self.device(no);
        if !device.is_running() {
            return;
        }
        let (rows, result) = with_look(&device, || action.run(&device));
        let failed = result.as_ref().err().map(Failed::new);
        let is_reader = failed == Some(Failed::Reader);
        let expected = match action.plan(&rows, device.id) {
            Err(failed) => Err(failed),
            // The store looks at the role before it looks at the rows.
            Ok(_) if is_reader => Err(Failed::Reader),
            Ok(change) => match change.apply(&rows) {
                Ok(after) => Ok((change, after)),
                Err((_, reason)) => Err(Failed::Refused(reason)),
            },
        };
        let found = failed.clone().map_or(Ok(()), Err);
        let wanted = expected.as_ref().map(|_| ()).map_err(Clone::clone);
        assert_eq!(found, wanted, "{action:?} on device {no} with {rows:#?}");
        // The store does not say this if it has refused the command for another reason.
        let can_write = match failed {
            None => Some(true),
            Some(Failed::Reader) => Some(false),
            _ => None,
        };
        self.world.saw(no, rows, can_write, None);
        self.count(
            match failed {
                None => "commands saved",
                Some(Failed::Ensure) => "commands that a condition ended",
                Some(Failed::Missing) => "commands without their row",
                Some(Failed::Reader) => "commands of a reader",
                _ => "commands that did not apply here",
            },
            1,
        );
        if self.world.apart.borrow()[no] {
            self.count("commands without a connection", 1);
        }
        if let Ok((change, after)) = expected {
            self.world.add(no, Item::Change(change));
            assert_eq!(tables(&device), after, "{action:?} has done something else");
        }
    }

    /// When everything has come to rest, whoever can reach the home must have the same as the home.
    fn settle(&mut self) {
        self.t.settle();
        self.count("times that everything came to rest", 1);
        let apart = self.world.apart.borrow().clone();
        let home = self.device(self.home);
        let home_rows = home.is_running().then(|| tables(&home));
        for no in 0..apart.len() {
            let device = self.device(no);
            if !device.is_running() {
                continue;
            }
            let state = self.t.state(&device);
            let conflicts = self.t.conflicts(&device);
            let numbers: Vec<_> = conflicts.iter().map(|conflict| conflict.number).collect();
            assert_eq!(numbers, state.refused, "conflicts of device {no}");
            assert_eq!(state.stopped, None);
            if no == self.home {
                // Whatever the home saves is confirmed at once, and never refused.
                assert!(conflicts.is_empty(), "the home has {conflicts:?}");
                assert_eq!(state.confirmed_through, state.own_last);
                assert!(state.blocked.is_empty());
                continue;
            }
            let own = self.world.past.borrow().devices[no].items.len();
            assert_eq!(state.own_last, own as u64, "own changes of device {no}");
            let confirmed = state.confirmed_through as usize;
            assert!(confirmed <= own);
            let is_waiting = |number: &&u64| **number > state.confirmed_through;
            assert_eq!(
                numbers.iter().find(is_waiting),
                None,
                "a change of device {no} only waits, and is a conflict already"
            );
            let rows = tables(&device);
            if !apart[no] && !apart[self.home] {
                assert_eq!(confirmed, own, "device {no} is at rest, but not confirmed");
                assert!(state.blocked.is_empty(), "{:?}", state.blocked);
                assert_eq!(Some(&rows), home_rows.as_ref(), "device {no} is at rest");
                self.count("devices compared at rest", 1);
            }
            self.count("changes that waited at rest", (own - confirmed) as u64);
            self.world.saw(no, rows, None, Some(confirmed));
            let mut past = self.world.past.borrow_mut();
            let known = &mut past.devices[no].refused;
            let refused = conflicts.into_iter().map(|conflict| {
                assert!(conflict.text.contains('('), "{} has no name", conflict.text);
                (
                    conflict.number as usize - 1,
                    (conflict.table, conflict.reason),
                )
            });
            let refused = refused.collect();
            for (at, reason) in &*known {
                assert_eq!(
                    std::collections::BTreeMap::get(&refused, at),
                    Some(reason),
                    "device {no} has forgotten a conflict"
                );
            }
            *known = refused;
        }
    }

    fn end(&mut self) {
        for no in 0..self.connected.len() {
            self.start(no);
            self.connect(no);
        }
        self.settle();
        self.t.same_everywhere();
        let past = self.world.past.borrow();
        let views = past.explain().unwrap_or_else(|err| panic!("{err}"));
        self.count("views of the home", views.home);
        self.count("views of others", views.others);
        self.count("views with own changes on top", views.with_own);
        self.count(
            "views without a change that does not fit",
            views.without_some,
        );
        let refused = past
            .devices
            .iter()
            .flat_map(|device| device.refused.values());
        for (_, reason) in refused {
            let name = match reason {
                Reason::Missing => "conflicts: row missing",
                Reason::Exists => "conflicts: row exists",
                Reason::Changed { .. } => "conflicts: value changed",
                Reason::Taken { .. } => "conflicts: unique value taken",
                Reason::CannotAdd { .. } => "conflicts: sum not possible",
                Reason::NotAllowed => "conflicts: not allowed",
                Reason::Invalid => panic!("the model makes no such change"),
            };
            self.count(name, 1);
        }
        let name = match past.devices.len() {
            2 => "runs with two devices",
            3 => "runs with three devices",
            _ => "runs with four devices",
        };
        self.count(name, 1);
    }
}
