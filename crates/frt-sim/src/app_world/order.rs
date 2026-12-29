//! Searches for the order that the home has given all changes, from what everybody has seen.
//!
//! Three rules must hold for it:
//!
//! 1. The changes of one device stay in their order.
//! 2. The home shows its log, and nothing else, at each moment.
//! 3. Every other device shows the beginning of this log, and on top those of its own changes that are
//!    not in it yet, without those that do not apply. This beginning never becomes shorter.

use std::collections::{BTreeMap, BTreeSet};

use frt_test::Reason;

use super::model::{Change, Refused, Tables, no_rows};

/// What has become a part of the log, or will.
#[derive(Debug, Clone)]
pub enum Item {
    Change(Change),
    /// Only the home decides. Also for a device that joins with it.
    Role {
        device: usize,
        can_write: bool,
    },
}

/// What a device has shown at some moment.
#[derive(Debug, Clone)]
pub struct Seen {
    pub rows: Tables,
    /// So many own items were there.
    pub own: usize,
    /// So many of them had their final place, if the test has asked for it.
    pub confirmed: Option<usize>,
    /// Whether the store has accepted a command of this person, if there was one.
    pub can_write: Option<bool>,
}

#[derive(Debug, Default)]
pub struct Device {
    /// It is a member from the beginning.
    pub from_start: bool,
    pub items: Vec<Item>,
    pub seen: Vec<Seen>,
    /// Own changes that did not count in the end.
    pub refused: BTreeMap<usize, Refused>,
}

#[derive(Debug, Default)]
pub struct Past {
    pub home: usize,
    pub devices: Vec<Device>,
}

/// How often each kind of view occurred.
#[derive(Debug, Default)]
pub struct Views {
    pub home: u64,
    pub others: u64,
    pub with_own: u64,
    pub without_some: u64,
}

/// More dead ends than these are not remembered. Then nobody knows whether there is an order.
const MAX_DEAD: usize = 300_000;

/// The state after a part of the log.
#[derive(Debug, Clone)]
struct Point {
    rows: Tables,
    /// `None` before the device joins.
    can_write: Vec<Option<bool>>,
    /// So many items of each device are in this part.
    taken: Vec<usize>,
}

/// So many items of each device, so many views of each device, and the rows.
type State = (Vec<usize>, Vec<usize>, Tables);

struct Search<'a> {
    past: &'a Past,
    path: Vec<Point>,
    /// From here on, no order explains the rest.
    dead: BTreeSet<State>,
    /// How far any order has come, and what was wrong then.
    furthest: usize,
    wrong: String,
}

impl Past {
    /// Find an order that explains everything, or say what the best one does not explain.
    pub fn explain(&self) -> Result<Views, String> {
        let from_start = |device: &Device| device.from_start.then_some(true);
        let mut search = Search {
            past: self,
            path: vec![Point {
                rows: no_rows(),
                can_write: self.devices.iter().map(from_start).collect(),
                taken: vec![0; self.devices.len()],
            }],
            dead: BTreeSet::new(),
            furthest: 0,
            wrong: String::new(),
        };
        if search.from(vec![0; self.devices.len()]) {
            return search.views();
        }
        let dead = search.dead.len();
        let what = match dead < MAX_DEAD {
            true => "no order of the changes explains what was seen",
            false => "the search for an order of the changes has given up",
        };
        Err(format!("{what}, after {dead} dead ends. {}", search.wrong))
    }

    /// Whether this device can show this now.
    fn fits(&self, no: usize, seen: &Seen, point: &Point) -> bool {
        match no == self.home {
            true => seen.own == point.taken[no] && seen.rows == point.rows,
            false => shows(&self.devices[no], no, seen, point).is_some(),
        }
    }

    /// Whether this view is only possible before the next own item of the device is in the log.
    fn comes_first(&self, no: usize, seen: &Seen, point: &Point) -> bool {
        let confirmed = seen.confirmed.filter(|_| no != self.home);
        confirmed.unwrap_or(seen.own) <= point.taken[no]
    }
}

impl Search<'_> {
    fn point(&self) -> &Point {
        self.path.last().expect("it has a beginning")
    }

    /// Go on from the last point. Each device has shown so many of its `views` before. Returns whether
    /// there is an order, which is the path then.
    fn from(&mut self, mut views: Vec<usize>) -> bool {
        let past = self.past;
        let point = self.point().clone();
        for (no, device) in past.devices.iter().enumerate() {
            // The first point that fits is the best one, because it leaves most for the next views.
            while let Some(seen) = device.seen.get(views[no])
                && past.fits(no, seen, &point)
            {
                views[no] += 1;
            }
        }
        let key = (point.taken.clone(), views, point.rows.clone());
        if self.dead.contains(&key) {
            return false;
        }
        let views = &key.1;
        let is_done = |(no, device): (usize, &Device)| {
            device.items.len() == point.taken[no] && device.seen.len() == views[no]
        };
        if past.devices.iter().enumerate().all(is_done) {
            return true;
        }
        for (no, device) in past.devices.iter().enumerate() {
            if self.dead.len() >= MAX_DEAD {
                return false;
            }
            let next = device.seen.get(views[no]);
            if next.is_some_and(|seen| past.comes_first(no, seen, &point)) {
                continue;
            }
            let Some(next) = self.next(&point, no) else {
                continue;
            };
            self.path.push(next);
            if self.from(views.clone()) {
                return true;
            }
            self.path.pop();
        }
        self.note(views, &point);
        self.dead.insert(key);
        false
    }

    fn note(&mut self, views: &[usize], point: &Point) {
        let past = self.past;
        let progress = point.taken.iter().chain(views).sum::<usize>();
        if progress >= self.furthest {
            self.furthest = progress;
            let next: Vec<_> = (past.devices.iter().zip(&point.taken).zip(views))
                .map(|((device, &taken), &shown)| {
                    let refused = device.refused.get(&taken);
                    (device.items.get(taken), refused, device.seen.get(shown))
                })
                .collect();
            self.wrong = format!(
                "The home has {:#?}\nand this is next for each device, with its reason and view:\n\
                 {next:#?}",
                point.rows
            );
        }
    }

    /// The point after the next item of a device. `None` if there is none, or if it would not have the
    /// result that everybody was told.
    fn next(&self, point: &Point, device: usize) -> Option<Point> {
        let taken = point.taken[device];
        let past = &self.past.devices[device];
        let mut next = point.clone();
        next.taken[device] += 1;
        let refused = match past.items.get(taken)? {
            Item::Role { device, can_write } => {
                next.can_write[*device] = Some(*can_write);
                None
            }
            Item::Change(_) if point.can_write[device] != Some(true) => {
                Some((None, Reason::NotAllowed))
            }
            Item::Change(change) => match change.apply(&point.rows) {
                Ok(rows) => {
                    next.rows = rows;
                    None
                }
                Err(refused) => Some(refused),
            },
        };
        (refused.as_ref() == past.refused.get(&taken)).then_some(next)
    }

    /// Compare all views with the whole path once more, in a simpler way, and count them.
    fn views(&self) -> Result<Views, String> {
        let mut views = Views::default();
        for (no, device) in self.past.devices.iter().enumerate() {
            if no == self.past.home {
                views.home += device.seen.len() as u64;
                continue;
            }
            let mut from = 0;
            for (at, seen) in device.seen.iter().enumerate() {
                let mut points = self.path.iter().enumerate().skip(from);
                let found =
                    points.find_map(|(at, point)| Some((at, shows(device, no, seen, point)?)));
                let Some((at, (own, without))) = found else {
                    return Err(format!(
                        "device {no} has shown {at} views, and then {seen:#?}\nThe log is {:#?}",
                        &self.path[from..]
                    ));
                };
                from = at;
                views.others += 1;
                views.with_own += u64::from(own > 0);
                views.without_some += u64::from(without > 0);
            }
        }
        Ok(views)
    }
}

/// Whether a device that knows this part of the log can show this. If it can, the result says how many
/// own changes are on top, and how many are left out.
fn shows(device: &Device, no: usize, seen: &Seen, point: &Point) -> Option<(usize, usize)> {
    let can_write = point.can_write[no]?;
    let taken = point.taken[no];
    if taken > seen.own
        || seen.confirmed.is_some_and(|confirmed| confirmed != taken)
        || seen.can_write.is_some_and(|expected| expected != can_write)
    {
        return None;
    }
    let mut rows = point.rows.clone();
    let (mut on_top, mut without) = (0, 0);
    for item in &device.items[taken..seen.own] {
        let Item::Change(change) = item else {
            continue;
        };
        match change.apply(&rows) {
            Ok(after) if can_write => {
                rows = after;
                on_top += 1;
            }
            _ => without += 1,
        }
    }
    (rows == seen.rows).then_some((on_top, without))
}
