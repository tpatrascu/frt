//! What the measurements of B2 and B3 share.
use super::*;
use std::{collections::BTreeMap, fs::File};

pub fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

pub fn report(label: &str, samples: &[Duration]) {
    let mut s = samples.to_vec();
    s.sort_unstable();
    println!(
        "{label:<52} n={:<3} min={:>8.2} median={:>8.2} max={:>8.2} ms",
        s.len(),
        ms(s[0]),
        ms(s[s.len() / 2]),
        ms(s[s.len() - 1])
    );
}

/// Bytes that no disk can compress.
pub fn noise(len: usize, seed: u64) -> Vec<u8> {
    let mut out = vec![0; len];
    blake3::Hasher::new()
        .update(&seed.to_le_bytes())
        .finalize_xof()
        .fill(&mut out);
    out
}

pub fn sync(path: &Path) -> File {
    let file = File::open(path).unwrap();
    file.sync_all().unwrap();
    file
}

/// A package with this many MB in one file.
pub fn large(home: &Home, name: &str, mb: usize) -> std::path::PathBuf {
    let assets = [("assets/model".to_owned(), noise(mb * 1_000_000, 1))];
    let path = home.with_assets(name, 1, DEFINE, QUERY, SCHEMA, 12, &assets);
    sync(&path);
    path
}

/// `uses()` for the database of another app of the same publisher.
pub fn uses_app(app: &str) -> String {
    let key = SigningKey::from_bytes(&[12; 32]);
    let publisher = format_publisher_key(&key.verifying_key().to_bytes());
    format!(
        "[database.tasks]\nuses = \"{publisher}/{app}/tasks\"\nneeds = [\"read tasks(space, id) where not archived\"]\n"
    )
}

/// Install apps. The first ones define the databases and the others share them.
pub fn populate(b: &Broker, home: &Home, apps: usize, databases: usize) {
    for i in 0..apps {
        let dbs = if i < databases {
            DEFINE.to_owned()
        } else {
            uses_app(&format!("App{}", i % databases))
        };
        install(b, home.pack(&format!("App{i}"), 1, &dbs, QUERY));
    }
}

/// The time that an app printed with `time`.
pub fn printed_time(out: &str) -> Duration {
    let ns = out.split_once("time ").unwrap().1.trim();
    Duration::from_nanos(ns.parse().unwrap())
}

/// Name, processor time in ns and context switches of every thread of a process.
pub fn threads(pid: u32, out: &mut BTreeMap<u32, (String, u64, u64)>) {
    for entry in fs::read_dir(format!("/proc/{pid}/task")).unwrap() {
        let dir = entry.unwrap().path();
        let read = |name| fs::read_to_string(dir.join(name)).unwrap();
        let cpu = read("schedstat")
            .split(' ')
            .next()
            .unwrap()
            .parse()
            .unwrap();
        let status = read("status");
        let switches = status.lines().filter(|l| l.contains("ctxt_switches"));
        let switches = switches.map(|l| l.rsplit('\t').next().unwrap().parse::<u64>().unwrap());
        let tid = dir.file_name().unwrap().to_str().unwrap().parse().unwrap();
        out.insert(tid, (read("comm").trim().to_owned(), cpu, switches.sum()));
    }
}
