//! Random rights and members, and which data could reach whom (`--test flow`).
//!
//! The reference is slow and simple: it puts a mark into each table of a space, and lets every app
//! carry it on until nothing changes anymore. Where a mark arrives is where data can get.

use std::collections::{BTreeMap, BTreeSet};

use frt_broker::flow::{Access, Audience, Flows, Rights, SpaceKey, Way};
use frt_broker::grants::{AppId, DatabaseId};
use frt_sync::crypto::PersonKey;

use crate::rng::Rng;

const TABLES: [&str; 5] = ["history", "lists", "notes", "tasks", "users"];
const DATABASES: usize = 3;

macro_rules! counts {
    ($($name:ident: $text:literal,)*) => {
        #[derive(Debug, Default)]
        pub struct Counts {
            pub steps: u64,
            $(pub $name: u64,)*
        }

        impl Counts {
            pub fn all(&self) -> Vec<(&'static str, u64)> {
                vec![$(($text, self.$name)),*]
            }

            pub fn too_rare(&self) -> Vec<&'static str> {
                let all = self.all().into_iter();
                all.filter(|(_, count)| *count < 100).map(|(name, _)| name).collect()
            }
        }
    };
}

counts! {
    ways: "ways between two spaces",
    long: "ways through several apps",
    longest: "ways through four apps or more",
    harmless: "spaces that data reaches, but nobody new",
    cut_off: "spaces that nobody hears from anymore",
    empty: "maps without a way",
    more_rights: "rights added",
    fewer_rights: "rights taken away",
    joined: "people who joined",
    left: "people who left",
    new: "ways that were new after that",
    nothing_new: "changes without a new way",
}

type Cell = (SpaceKey, &'static str);

/// Whether this app may do something with a table in a space that exists.
fn may(rights: &Rights, app: AppId, (key, table): Cell, writes: bool) -> bool {
    rights.apps[&app].iter().any(|access| {
        let tables = if writes { &access.write } else { &access.read };
        access.database == key.0
            && access
                .spaces
                .as_ref()
                .is_none_or(|own| own.contains(&key.1))
            && tables.contains(table)
    })
}

/// How data from one space spreads: which cells have the mark, and after how many apps.
struct Spread {
    apps: BTreeMap<AppId, usize>,
    cells: BTreeMap<Cell, usize>,
}

fn spread(rights: &Rights, from: SpaceKey) -> Spread {
    let all = rights.spaces.keys();
    let all: Vec<Cell> = all
        .flat_map(|&key| TABLES.map(|table| (key, table)))
        .collect();
    let first = all.iter().filter(|cell| cell.0 == from);
    let mut cells: BTreeMap<_, _> = first.map(|&cell| (cell, 0)).collect();
    let mut apps = BTreeMap::new();
    // One app further in each round.
    for round in 1.. {
        let before = apps.len();
        for &app in rights.apps.keys() {
            let mut marked = cells.iter().filter(|(_, at)| **at < round);
            if !apps.contains_key(&app) && marked.any(|(&cell, _)| may(rights, app, cell, false)) {
                apps.insert(app, round);
            }
        }
        for (&app, _) in apps.iter().filter(|(_, at)| **at == round) {
            for &cell in all.iter().filter(|&&cell| may(rights, app, cell, true)) {
                cells.entry(cell).or_insert(round);
            }
        }
        if apps.len() == before {
            break;
        }
    }
    Spread { apps, cells }
}

/// The first way of this length, if the numbers of the apps are tried in order.
fn first_way(
    rights: &Rights,
    from: SpaceKey,
    to: SpaceKey,
    length: usize,
    way: &mut Vec<AppId>,
) -> bool {
    let is_any = |app, writes, key| {
        let mut cells = TABLES.iter().map(|&table| (key, table));
        cells.any(|cell| may(rights, app, cell, writes))
    };
    if way.len() == length {
        return is_any(way[length - 1], true, to);
    }
    for &app in rights.apps.keys() {
        let fits = match way.last() {
            None => is_any(app, false, from),
            Some(&last) => rights.spaces.keys().any(|&key| {
                let mut cells = TABLES.iter().map(|&table| (key, table));
                cells.any(|cell| may(rights, last, cell, true) && may(rights, app, cell, false))
            }),
        };
        if fits {
            way.push(app);
            if first_way(rights, from, to, length, way) {
                return true;
            }
            way.pop();
        }
    }
    false
}

type Pairs = BTreeMap<(SpaceKey, SpaceKey), BTreeSet<PersonKey>>;

/// Everything that the map has to say, computed slowly.
fn reference(rights: &Rights, counts: &mut Counts) -> (Pairs, BTreeMap<SpaceKey, Spread>) {
    let mut pairs = Pairs::new();
    let spreads = rights
        .spaces
        .keys()
        .map(|&from| (from, spread(rights, from)));
    let spreads: BTreeMap<_, _> = spreads.collect();
    for (&from, spread) in &spreads {
        let reached: BTreeSet<_> = spread.cells.keys().map(|cell| cell.0).collect();
        for to in reached.into_iter().filter(|&to| to != from) {
            let end = &rights.spaces[&to];
            let known = &rights.spaces[&from].people;
            let others: BTreeSet<_> = end.people.difference(known).copied().collect();
            if end.is_cut_off {
                counts.cut_off += 1;
            } else if others.is_empty() {
                counts.harmless += 1;
            } else {
                pairs.insert((from, to), others);
            }
        }
    }
    (pairs, spreads)
}

/// The spaces and people of ways, each pair once.
fn pairs<'a>(ways: impl IntoIterator<Item = Way<'a>>) -> Result<Pairs, String> {
    let mut pairs = Pairs::new();
    for way in ways {
        let people: BTreeSet<_> = way.seen_by.iter().copied().collect();
        if people.len() != way.seen_by.len() {
            return Err(format!("somebody is there twice: {way:?}"));
        }
        if pairs.insert((way.from, way.to), people).is_some() {
            return Err(format!("a second way: {way:?}"));
        }
    }
    Ok(pairs)
}

fn check(rights: &Rights, counts: &mut Counts) -> Result<(Flows, Pairs), String> {
    let flows = Flows::of(rights);
    let (expected, spreads) = reference(rights, counts);
    let found = pairs(flows.ways())?;
    if found != expected {
        return Err(format!(
            "{rights:#?}\nfound {found:?}\nexpected {expected:?}"
        ));
    }
    for way in flows.ways() {
        let spread = &spreads[&way.from];
        // Written there first after so many apps.
        let cells = spread.cells.iter().filter(|(cell, _)| cell.0 == way.to);
        let length = cells.map(|(_, &round)| round).min().unwrap_or(0);
        let mut best = Vec::new();
        first_way(rights, way.from, way.to, length, &mut best);
        if way.through != best {
            return Err(format!("{rights:#?}\n{way:?}\nexpected {best:?}"));
        }
        if way.through.iter().any(|app| !spread.apps.contains_key(app)) {
            return Err(format!("an app that never gets it: {way:?}"));
        }
        counts.ways += 1;
        counts.long += u64::from(length > 1);
        counts.longest += u64::from(length > 3);
    }
    counts.empty += u64::from(expected.is_empty());
    Ok((flows, expected))
}

struct Run {
    rng: Rng,
    /// The more, the more everything is connected.
    density: usize,
}

impl Run {
    fn tables(&mut self) -> BTreeSet<String> {
        let mut tables = BTreeSet::new();
        for table in TABLES {
            if self.rng.percent(self.density) {
                tables.insert(table.to_owned());
            }
        }
        tables
    }

    fn person(&mut self) -> PersonKey {
        PersonKey([self.rng.below(8) as u8; 32])
    }

    fn database(&mut self) -> DatabaseId {
        [self.rng.below(DATABASES) as u8; 32]
    }

    fn access(&mut self, rights: &Rights) -> Access {
        let database = self.database();
        let own = rights.spaces.keys().filter(|key| key.0 == database);
        let mut spaces = BTreeSet::new();
        for key in own {
            if self.rng.percent(self.density) {
                spaces.insert(key.1);
            }
        }
        // One that does not exist.
        if self.rng.percent(5) {
            spaces.insert(99);
        }
        Access {
            database,
            spaces: (!self.rng.percent(15)).then_some(spaces),
            read: self.tables(),
            write: self.tables(),
        }
    }

    fn audience(&mut self) -> Audience {
        let count = 1 + self.rng.below(4);
        Audience {
            people: (0..count).map(|_| self.person()).collect(),
            is_cut_off: self.rng.percent(5),
        }
    }

    fn rights(&mut self) -> Rights {
        let mut rights = Rights {
            is_complete: true,
            ..Rights::default()
        };
        for number in 0..1 + self.rng.below(10) {
            // The same numbers in several databases.
            let key = (self.database(), number as u64 / 2);
            let audience = self.audience();
            rights.spaces.insert(key, audience);
        }
        for app in 1..=1 + self.rng.below(8) {
            let accesses = (0..1 + self.rng.below(3)).map(|_| self.access(&rights));
            let accesses = accesses.collect();
            rights.apps.insert(app as AppId, accesses);
        }
        rights
    }

    fn change(&mut self, rights: &mut Rights, counts: &mut Counts) {
        let apps: Vec<_> = rights.apps.keys().copied().collect();
        let keys: Vec<_> = rights.spaces.keys().copied().collect();
        let (app, key) = (*self.rng.pick(&apps), *self.rng.pick(&keys));
        match self.rng.below(4) {
            0 => {
                counts.more_rights += 1;
                let new = self.access(rights);
                rights.apps.entry(app).or_default().push(new);
            }
            1 => {
                counts.fewer_rights += 1;
                rights.apps.entry(app).or_default().pop();
            }
            2 => {
                counts.joined += 1;
                let new = self.person();
                rights.spaces.entry(key).or_default().people.insert(new);
            }
            _ => {
                counts.left += 1;
                rights.spaces.entry(key).or_default().people.pop_first();
            }
        }
    }
}

pub fn run(seed: u64, counts: &mut Counts) -> Result<(), String> {
    let mut rng = Rng::new(seed);
    let density = 10 + rng.below(50);
    let mut run = Run { rng, density };
    let mut rights = run.rights();
    let (mut flows, mut known) = check(&rights, counts)?;
    for _ in 0..3 {
        counts.steps += 1;
        run.change(&mut rights, counts);
        let (next, all) = check(&rights, counts)?;
        // A way counts by its two spaces and the people who can see it.
        let mut expected = Pairs::new();
        for (pair, people) in &all {
            let before = known.get(pair).cloned().unwrap_or_default();
            let new: BTreeSet<_> = people.difference(&before).copied().collect();
            if !new.is_empty() {
                expected.insert(*pair, new);
            }
        }
        let new = next.new_since(&flows);
        let ends: Vec<_> = new.iter().map(|way| way.to).collect();
        let mut groups = ends.clone();
        groups.dedup();
        if groups.len() != ends.iter().collect::<BTreeSet<_>>().len() {
            return Err(format!("not grouped by the space at the end: {ends:?}"));
        }
        let found = pairs(new)?;
        if found != expected {
            return Err(format!("{rights:#?}\nnew {found:?}\nexpected {expected:?}"));
        }
        counts.new += expected.len() as u64;
        counts.nothing_new += u64::from(expected.is_empty());
        (flows, known) = (next, all);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    /// The largest one that a broker has to compute: 60 apps, 300 spaces and 20 tables.
    fn large(density: usize) -> Rights {
        let mut rng = Rng::new(7);
        let mut some = |all: usize| -> Vec<usize> {
            let mut some: Vec<_> = (0..all).filter(|_| rng.percent(density)).collect();
            some.push(rng.below(all));
            some
        };
        let mut spaces = BTreeMap::new();
        for number in 0..300 {
            // Everybody is in some of them, together with others.
            let people = some(100)
                .into_iter()
                .map(|person| PersonKey([person as u8; 32]));
            let audience = Audience {
                people: people.collect(),
                is_cut_off: false,
            };
            spaces.insert(([(number % 5) as u8; 32], number), audience);
        }
        let names = |some: Vec<usize>| -> BTreeSet<String> {
            some.into_iter()
                .map(|table| format!("table {table}"))
                .collect()
        };
        let mut apps = BTreeMap::new();
        for app in 0..60 {
            let accesses = (0..5).map(|database| {
                let chosen = some(300).into_iter().map(|space| space as u64);
                Access {
                    database: [database; 32],
                    spaces: (app % 10 != 0).then(|| chosen.collect()),
                    read: names(some(20)),
                    write: names(some(20)),
                }
            });
            apps.insert(app, accesses.collect());
        }
        Rights {
            apps,
            spaces,
            is_complete: true,
        }
    }

    #[test]
    fn a_large_map_is_computed_quickly() {
        for density in [1, 5, 20, 60, 100] {
            let rights = large(density);
            let mut times = [vec![], vec![]];
            let mut count = 0;
            for _ in 0..5 {
                let started = Instant::now();
                let flows = Flows::of(&rights);
                times[0].push(started.elapsed());
                let started = Instant::now();
                count = flows.new_since(&Flows::default()).len();
                times[1].push(started.elapsed());
            }
            let [map, new] = times.map(|mut times| {
                times.sort();
                times[2]
            });
            println!("{density} %: {count} ways in {map:?}, all of them new in {new:?}");
            // A debug build is much slower.
            if !cfg!(debug_assertions) {
                assert!(map.as_millis() < 100, "{map:?}");
            }
        }
    }
}
