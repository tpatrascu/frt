//! Which data could reach whom, and through which apps. Pure: rights and members go in, and ways come
//! out.
//!
//! An app that reads one space and writes into another one can carry data between them. So can several
//! apps together, if one writes a table that the next one reads. A way counts if somebody in the space
//! at its end is not in the one at its beginning.
//!
//! The map says what is possible, not what apps do. It does not look at rows and columns: a right with a
//! condition counts like one for the whole table, and marking a row counts like writing it.
//!
//! Finding all ways from each table takes much too long. So the first step is which app reaches which
//! other one directly, and only then the ways from each space.

use std::collections::{BTreeMap, BTreeSet};

use frt_sync::crypto::PersonKey;

use crate::grants::{AppId, DatabaseId};
use crate::proto::{StoreGrant, StoredTableGrant};

/// Different databases can have spaces with the same number.
pub type SpaceKey = (DatabaseId, u64);

/// How often the map is computed again because something has changed meanwhile.
const MAX_ATTEMPTS: usize = 3;

/// What an app may do with some tables of a database, in the same spaces for all of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Access {
    pub database: DatabaseId,
    /// `None` means all, also those that come later.
    pub spaces: Option<BTreeSet<u64>>,
    pub read: BTreeSet<String>,
    /// Also if it may only change or delete rows. Each of them can carry something.
    pub write: BTreeSet<String>,
}

impl Access {
    pub(crate) fn new(database: DatabaseId, rights: &StoreGrant) -> Self {
        let tables = |is_wanted: fn(&StoredTableGrant) -> bool| {
            let tables = rights.tables.iter().filter(|table| is_wanted(table));
            tables.map(|table| table.table.clone()).collect()
        };
        let spaces = rights.spaces.as_ref();
        Self {
            database,
            spaces: spaces.map(|spaces| spaces.iter().copied().collect()),
            read: tables(|table| !table.read.is_empty()),
            write: tables(|table| {
                !table.insert.is_empty() || !table.update.is_empty() || table.delete
            }),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Audience {
    /// Not their devices.
    pub people: BTreeSet<PersonKey>,
    /// This computer was removed from the space. What it writes there reaches nobody.
    pub is_cut_off: bool,
}

/// Everything that the map depends on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rights {
    pub apps: BTreeMap<AppId, Vec<Access>>,
    pub spaces: BTreeMap<SpaceKey, Audience>,
    /// Otherwise there are more spaces, and nobody knows yet which.
    pub is_complete: bool,
}

/// All ways, each of them the shortest one between its two spaces.
#[derive(Debug, Clone, Default)]
pub struct Flows {
    keys: Vec<SpaceKey>,
    /// Of each space, in order.
    people: Vec<Vec<PersonKey>>,
    /// Many ways between different spaces go through the same apps.
    routes: Vec<Vec<AppId>>,
    /// From, to, and the number of the route. In order.
    pairs: Vec<(u32, u32, u32)>,
}

/// Data could get from one space to the other.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Way<'a> {
    pub from: SpaceKey,
    pub to: SpaceKey,
    /// The first one reads, and the last one writes. If there are several shortest ways, the one with
    /// the smallest numbers.
    pub through: &'a [AppId],
    /// Who is only in the second space. For new ways, only those for whom it is new.
    pub seen_by: Vec<PersonKey>,
}

/// A set of small numbers.
#[derive(Clone)]
struct Bits(Vec<u64>);

impl Bits {
    fn new(size: usize) -> Self {
        Self(vec![0; size.div_ceil(64)])
    }

    fn add(&mut self, number: usize) {
        self.0[number / 64] |= 1 << (number % 64);
    }

    fn meets(&self, other: &Self) -> bool {
        self.0
            .iter()
            .zip(&other.0)
            .any(|(own, other)| own & other != 0)
    }

    /// Add all of `other`, and call `new` with those that were not there.
    fn take(&mut self, other: &Self, mut new: impl FnMut(usize)) {
        for (at, (own, other)) in self.0.iter_mut().zip(&other.0).enumerate() {
            let mut added = other & !*own;
            *own |= added;
            while added != 0 {
                new(at * 64 + added.trailing_zeros() as usize);
                added &= added - 1;
            }
        }
    }
}

/// Whether somebody in `to` is not in `from`. Both are in order.
fn has_others(from: &[PersonKey], to: &[PersonKey]) -> bool {
    let mut from = from.iter();
    // `find` goes on where it has stopped.
    to.iter()
        .any(|person| from.find(|it| *it >= person) != Some(person))
}

fn others(from: &[PersonKey], to: &[PersonKey]) -> Vec<PersonKey> {
    let is_new = |person: &&PersonKey| from.binary_search(person).is_err();
    to.iter().filter(is_new).copied().collect()
}

/// The spaces of an access that exist.
fn spaces_of<'a>(
    access: &'a Access,
    keys: &'a BTreeMap<SpaceKey, usize>,
) -> impl Iterator<Item = usize> + 'a {
    let all = (access.database, 0)..=(access.database, u64::MAX);
    let is_chosen = |space| {
        access
            .spaces
            .as_ref()
            .is_none_or(|own| own.contains(&space))
    };
    let own = keys
        .range(all)
        .filter(move |((_, space), _)| is_chosen(*space));
    own.map(|(_, &number)| number)
}

/// An access with its spaces as numbers.
struct Reach<'a> {
    access: &'a Access,
    spaces: Bits,
}

impl<'a> Reach<'a> {
    fn new(access: &'a Access, keys: &BTreeMap<SpaceKey, usize>) -> Self {
        let mut spaces = Bits::new(keys.len());
        spaces_of(access, keys).for_each(|space| spaces.add(space));
        Self { access, spaces }
    }
}

/// Whether one app can write something that the other one can read. Spaces of different databases have
/// different numbers.
fn is_linked(from: &[Reach], to: &[Reach]) -> bool {
    from.iter().any(|from| {
        to.iter().any(|to| {
            from.spaces.meets(&to.spaces) && !from.access.write.is_disjoint(&to.access.read)
        })
    })
}

impl Flows {
    pub fn of(rights: &Rights) -> Self {
        let keys: Vec<_> = rights.spaces.keys().copied().collect();
        let numbers: BTreeMap<_, _> = keys
            .iter()
            .enumerate()
            .map(|(no, key)| (*key, no))
            .collect();
        let audiences = rights.spaces.values();
        let people: Vec<Vec<_>> = audiences
            .map(|audience| audience.people.iter().copied().collect())
            .collect();
        let apps: Vec<_> = rights.apps.iter().collect();

        // Who reads something in a space, and where an app writes something that others get.
        let mut readers = vec![vec![]; keys.len()];
        let mut drains = vec![Bits::new(keys.len()); apps.len()];
        for (no, (_, accesses)) in apps.iter().enumerate() {
            let mut reads = BTreeSet::new();
            for access in accesses.iter() {
                if !access.read.is_empty() {
                    reads.extend(spaces_of(access, &numbers));
                }
                if !access.write.is_empty() {
                    let spaces = spaces_of(access, &numbers);
                    let is_open = |space: &usize| !rights.spaces[&keys[*space]].is_cut_off;
                    spaces
                        .filter(is_open)
                        .for_each(|space| drains[no].add(space));
                }
            }
            for space in reads {
                readers[space].push(no);
            }
        }
        // The apps have the order of their numbers, and so do these lists.
        let reaches = apps.iter().map(|(_, accesses)| {
            let accesses = accesses.iter();
            accesses
                .map(|access| Reach::new(access, &numbers))
                .collect()
        });
        let reaches: Vec<Vec<_>> = reaches.collect();
        let next = |from: &Vec<_>| {
            let to = reaches.iter().enumerate();
            let to = to.filter(|(_, to)| is_linked(from, to));
            to.map(|(no, _)| no).collect::<Vec<_>>()
        };
        let next: Vec<_> = reaches.iter().map(next).collect();

        let mut flows = Self {
            keys,
            people,
            routes: vec![],
            pairs: vec![],
        };
        // Many spaces are read by the same apps. The ways from there on are the same as well.
        let mut known: BTreeMap<&[usize], Vec<(u32, u32)>> = BTreeMap::new();
        for (from, readers) in readers.iter().enumerate() {
            let reached = known.entry(readers.as_slice()).or_insert_with(|| {
                let routes = &mut flows.routes;
                reach(readers, &next, &drains, |route| {
                    routes.push(route.iter().map(|&app| *apps[app].0).collect());
                    (routes.len() - 1) as u32
                })
            });
            for &(to, route) in reached.iter() {
                if has_others(&flows.people[from], &flows.people[to as usize]) {
                    flows.pairs.push((from as u32, to, route));
                }
            }
        }
        flows
    }

    fn way(&self, (from, to, route): (u32, u32, u32)) -> Way<'_> {
        let (from, to) = (from as usize, to as usize);
        Way {
            from: self.keys[from],
            to: self.keys[to],
            through: &self.routes[route as usize],
            seen_by: others(&self.people[from], &self.people[to]),
        }
    }

    /// In the order of their spaces.
    pub fn ways(&self) -> impl Iterator<Item = Way<'_>> {
        self.pairs.iter().map(|&pair| self.way(pair))
    }

    /// Who could see data of the first space in the second one.
    fn seen_by(&self, from: SpaceKey, to: SpaceKey) -> Vec<PersonKey> {
        let number = |key| self.keys.binary_search(&key).ok();
        let (Some(from), Some(to)) = (number(from), number(to)) else {
            return vec![];
        };
        let pair = (from as u32, to as u32);
        let found = (self.pairs).binary_search_by_key(&pair, |&(from, to, _)| (from, to));
        found.map_or(vec![], |_| others(&self.people[from], &self.people[to]))
    }

    /// What was not possible before, grouped by the space at the end. Those that new people see most
    /// come first. If only the apps on the way are others, it is not new.
    pub fn new_since<'a>(&'a self, before: &Flows) -> Vec<Way<'a>> {
        let new = self.ways().filter_map(|mut way| {
            let known = before.seen_by(way.from, way.to);
            way.seen_by
                .retain(|person| known.binary_search(person).is_err());
            (!way.seen_by.is_empty()).then_some(way)
        });
        let mut new: Vec<_> = new.collect();
        let mut most = BTreeMap::new();
        for way in &new {
            let count = most.entry(way.to).or_insert(0);
            *count = way.seen_by.len().max(*count);
        }
        new.sort_by_cached_key(|way| (usize::MAX - most[&way.to], way.to, way.from));
        new
    }
}

/// Where data can get that these apps have read: the spaces in order, each with the number that `add`
/// has given to its route.
fn reach(
    readers: &[usize],
    next: &[Vec<usize>],
    drains: &[Bits],
    mut add: impl FnMut(&[usize]) -> u32,
) -> Vec<(u32, u32)> {
    // The apps in the order in which they are reached. Those with a shorter way come first, and among
    // equal ones those with smaller numbers, because the ones before them have this order too. So the
    // first app that writes into a space is the end of the way there.
    let mut order: Vec<(usize, Option<usize>)> = Vec::new();
    let mut is_known = vec![false; next.len()];
    for &app in readers {
        is_known[app] = true;
        order.push((app, None));
    }
    let mut done = 0;
    while let Some(&(app, _)) = order.get(done) {
        for &app in &next[app] {
            if !std::mem::replace(&mut is_known[app], true) {
                order.push((app, Some(done)));
            }
        }
        done += 1;
    }
    let mut found = Bits(
        drains
            .first()
            .map_or(vec![], |drains| vec![0; drains.0.len()]),
    );
    let mut reached = Vec::new();
    for (at, &(app, _)) in order.iter().enumerate() {
        let mut spaces = Vec::new();
        found.take(&drains[app], |space| spaces.push(space as u32));
        if spaces.is_empty() {
            continue;
        }
        let mut route = vec![];
        let mut step = Some(at);
        while let Some(at) = step {
            let (app, before) = order[at];
            route.push(app);
            step = before;
        }
        route.reverse();
        let route = add(&route);
        reached.extend(spaces.into_iter().map(|space| (space, route)));
    }
    reached.sort_unstable();
    reached
}

/// Compute the map from a copy of the rights. This takes a while, so if they are others afterwards, it
/// begins again. Returns whether the result fits the last copy, and that is complete.
pub(crate) fn settled<E>(mut copy: impl FnMut() -> Result<Rights, E>) -> Result<(Flows, bool), E> {
    let mut rights = copy()?;
    let mut attempt = 1;
    loop {
        let flows = Flows::of(&rights);
        let now = copy()?;
        if now == rights || attempt == MAX_ATTEMPTS {
            return Ok((flows, now == rights && now.is_complete));
        }
        rights = now;
        attempt += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DB: DatabaseId = [1; 32];
    const OTHER: DatabaseId = [2; 32];

    fn person(number: u8) -> PersonKey {
        PersonKey([number; 32])
    }

    fn space(people: &[u8]) -> Audience {
        Audience {
            people: people.iter().map(|&number| person(number)).collect(),
            is_cut_off: false,
        }
    }

    fn access(spaces: Option<&[u64]>, read: &[&str], write: &[&str]) -> Access {
        let names = |names: &[&str]| names.iter().map(|&name| name.to_owned()).collect();
        Access {
            database: DB,
            spaces: spaces.map(|spaces| spaces.iter().copied().collect()),
            read: names(read),
            write: names(write),
        }
    }

    /// Notes are private, 2 is private too, and 3 is shared with two others.
    fn rights(apps: &[(AppId, Vec<Access>)]) -> Rights {
        Rights {
            apps: apps.iter().cloned().collect(),
            spaces: BTreeMap::from([
                ((DB, 1), space(&[1])),
                ((DB, 2), space(&[1])),
                ((DB, 3), space(&[1, 2, 3])),
            ]),
            is_complete: true,
        }
    }

    type Found = Vec<(u64, u64, Vec<AppId>, Vec<PersonKey>)>;

    fn list<'a>(ways: impl IntoIterator<Item = Way<'a>>) -> Found {
        let ways = ways.into_iter();
        ways.map(|way| (way.from.1, way.to.1, way.through.to_vec(), way.seen_by))
            .collect()
    }

    fn found(rights: &Rights) -> Found {
        list(Flows::of(rights).ways())
    }

    #[test]
    fn two_harmless_apps_are_a_way_together() {
        let reports = vec![
            access(Some(&[1]), &["notes"], &[]),
            access(Some(&[2]), &[], &["tasks"]),
        ];
        let reads_other = access(Some(&[2]), &["lists"], &[]);
        let writes = access(Some(&[3]), &["tasks"], &["tasks"]);
        // The second app cannot read what the first one writes. Only its own space 2 leaks.
        let apart = rights(&[(5, reports.clone()), (7, vec![reads_other, writes.clone()])]);
        let two = || vec![person(2), person(3)];
        assert_eq!(found(&apart), [(2, 3, vec![7], two())]);
        let reads = access(Some(&[2]), &["tasks"], &[]);
        let together = rights(&[(5, reports), (7, vec![reads, writes])]);
        let expected = [(1, 3, vec![5, 7], two()), (2, 3, vec![7], two())];
        assert_eq!(found(&together), expected);
    }

    #[test]
    fn a_way_needs_somebody_who_does_not_see_the_data_yet() {
        let all = access(None, &["tasks"], &["tasks"]);
        let mut rights = rights(&[(1, vec![all])]);
        // Out of 3, everybody sees both others already.
        let two = || vec![person(2), person(3)];
        let expected = [(1, 3, vec![1], two()), (2, 3, vec![1], two())];
        assert_eq!(found(&rights), expected);
        // It is not enough that there are as many people.
        rights.spaces.insert((DB, 2), space(&[1, 2, 4]));
        assert_eq!(found(&rights).len(), 4);
        // Nobody hears of a space from which this computer was removed. Its rows are still here.
        let old = rights.spaces.get_mut(&(DB, 3)).unwrap();
        old.is_cut_off = true;
        let expected = [
            (1, 2, vec![1], vec![person(2), person(4)]),
            (3, 2, vec![1], vec![person(4)]),
        ];
        assert_eq!(found(&rights), expected);
    }

    #[test]
    fn spaces_with_the_same_number_in_other_databases_are_others() {
        let mut elsewhere = access(None, &["tasks"], &["tasks"]);
        elsewhere.database = OTHER;
        let apps = [
            (1, vec![access(Some(&[1]), &["tasks"], &["tasks"])]),
            (2, vec![elsewhere]),
        ];
        let mut rights = rights(&apps);
        rights.spaces.insert((OTHER, 1), space(&[1, 9]));
        assert_eq!(found(&rights), []);
        // A space that does not exist yet connects nobody.
        rights
            .apps
            .insert(3, vec![access(Some(&[77]), &["tasks"], &["tasks"])]);
        assert_eq!(found(&rights), []);
    }

    #[test]
    fn the_shortest_way_with_the_smallest_numbers_is_shown() {
        let reads = |space: u64| access(Some(&[space]), &["tasks"], &[]);
        let writes = |space: u64| access(Some(&[space]), &[], &["tasks"]);
        // 1 → 9 → 3 is as long as 2 → 4 → 3. The way over 9 begins with the smaller number.
        let mut rights = Rights {
            apps: BTreeMap::from([
                (1, vec![reads(1), writes(10)]),
                (2, vec![reads(1), writes(20)]),
                (4, vec![reads(20), writes(3)]),
                (9, vec![reads(10), writes(3)]),
            ]),
            spaces: BTreeMap::from([
                ((DB, 1), space(&[1])),
                ((DB, 3), space(&[1, 2])),
                ((DB, 10), space(&[1])),
                ((DB, 20), space(&[1])),
            ]),
            is_complete: true,
        };
        let way = |rights: &Rights| {
            let ways = found(rights);
            ways.into_iter().find(|way| way.0 == 1).unwrap().2
        };
        assert_eq!(way(&rights), [1, 9]);
        rights.apps.insert(8, vec![reads(1), writes(3)]);
        assert_eq!(way(&rights), [8]);
    }

    #[test]
    fn only_what_was_not_possible_before_is_new() {
        let all = |write: &[&str]| access(None, &["tasks"], write);
        let mut before = rights(&[(5, vec![all(&["tasks"])])]);
        before.spaces.insert((DB, 4), space(&[1, 5]));
        let first = Flows::of(&before);
        assert_eq!(list(first.new_since(&first)), []);
        let count = first.ways().count();
        // Everything is new if there was nothing. The space with the most new people comes first.
        let new = list(first.new_since(&Flows::default()));
        let ends: Vec<_> = new.iter().map(|way| (way.1, way.0)).collect();
        assert_eq!(ends, [(3, 1), (3, 2), (3, 4), (4, 1), (4, 2), (4, 3)]);
        assert_eq!(new.len(), count);
        // The same ways through an app with a smaller number.
        let mut after = before.clone();
        after.apps.insert(2, vec![all(&["tasks"])]);
        let same = Flows::of(&after);
        assert!(same.ways().all(|way| way.through == [2]));
        assert_eq!(list(same.new_since(&first)), []);
        // Somebody joins space 4: only what they see is new, and only from where they are not.
        after.spaces.insert((DB, 4), space(&[1, 3, 5]));
        let joined = Flows::of(&after);
        let expected = [
            (1, 4, vec![2], vec![person(3)]),
            (2, 4, vec![2], vec![person(3)]),
        ];
        assert_eq!(list(joined.new_since(&first)), expected);
        // Whoever leaves a space could still see its data in another one.
        let left = [(4, 3, vec![5], vec![person(3)])];
        assert_eq!(list(first.new_since(&joined)), left);
    }

    #[test]
    fn every_kind_of_change_counts_as_writing() {
        let words = |is_there: bool| {
            if is_there {
                vec!["title".to_owned()]
            } else {
                vec![]
            }
        };
        for (insert, update, delete, writes) in [
            (false, false, false, false),
            (true, false, false, true),
            (false, true, false, true),
            (false, false, true, true),
        ] {
            let table = StoredTableGrant {
                table: "tasks".into(),
                read: words(true),
                insert: words(insert),
                update: words(update),
                delete,
                condition: Some("not archived".into()),
            };
            let rights = StoreGrant {
                spaces: Some(vec![3, 1]),
                tables: vec![table],
                query_ms: 1,
                query_memory_bytes: 1,
                indexes: 1,
                unread_ms: 1,
            };
            let write: &[&str] = if writes { &["tasks"] } else { &[] };
            assert_eq!(
                Access::new(DB, &rights),
                access(Some(&[1, 3]), &["tasks"], write)
            );
        }
    }

    #[test]
    fn a_map_of_rights_that_change_begins_again() {
        for changes in 0..5 {
            let mut copies = 0;
            let result = settled(|| {
                copies += 1;
                let app = copies.min(changes + 1);
                let all = access(None, &["tasks"], &["tasks"]);
                Ok::<_, ()>(rights(&[(app, vec![all])]))
            });
            let (flows, is_complete) = result.unwrap();
            assert_eq!(is_complete, changes < 3, "{changes} changes");
            assert_eq!(copies, changes.min(2) + 2);
            // The last one that was computed.
            let app = (changes + 1).min(3);
            assert!(flows.ways().all(|way| way.through == [app]));
        }
        assert!(settled(|| Err::<Rights, _>("gone")).is_err());
        let unknown = settled(|| Ok::<_, ()>(Rights::default()));
        assert!(!unknown.unwrap().1);
    }
}
