//! Reads the items of programs, also of damaged ones.

use frt_items::{Action, Item, Program, Type};
use frt_package::items::{ItemsError, read_items};

/// A program with nothing but the names of its sections and one more section.
fn elf(name: &str, content: &[u8]) -> Vec<u8> {
    let names = format!("\0.shstrtab\0{name}\0");
    let mut file = vec![0; 64];
    file[..6].copy_from_slice(b"\x7fELF\x02\x01");
    let mut section = |name: u32, kind: u32, bytes: &[u8]| {
        let mut header = [0; 64];
        header[..4].copy_from_slice(&name.to_le_bytes());
        header[4..8].copy_from_slice(&kind.to_le_bytes());
        header[0x18..0x20].copy_from_slice(&(file.len() as u64).to_le_bytes());
        header[0x20..0x28].copy_from_slice(&(bytes.len() as u64).to_le_bytes());
        file.extend(bytes);
        header
    };
    let headers = [
        [0; 64],
        section(1, 3, names.as_bytes()),
        section(11, 1, content),
    ];
    let start = file.len() as u64;
    file[0x28..0x30].copy_from_slice(&start.to_le_bytes());
    for (at, value) in [(0x3a, 64), (0x3c, 3), (0x3e, 1_u16)] {
        file[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }
    file.extend(headers.concat());
    file
}

fn items() -> Vec<u8> {
    const QUERY: Item<'_> = Item::Query {
        is_live: true,
        schema: "schema.sql",
        name: "Open",
        file: "src/queries.rs",
        line: 4,
        sql: "SELECT id FROM tasks",
        params: &[],
    };
    const LIBRARY: Item<'_> = Item::Library;
    let library: [u8; LIBRARY.size()] = LIBRARY.encode();
    let query: [u8; QUERY.size()] = QUERY.encode();
    // The linker can leave a gap.
    [&library[..], &[0; 7], &query].concat()
}

#[test]
fn the_section_is_found_by_its_name() {
    let program = read_items(&elf("frt_items", &items())).unwrap();
    assert!(program.has_library);
    let live = &program.databases["schema.sql"].live;
    assert_eq!(live.first().unwrap().sql.text, "SELECT id FROM tasks");

    let other = read_items(&elf("frt_item", &items()));
    assert_eq!(other, Err(ItemsError::NoItems));
    let damaged = read_items(&elf("frt_items", b"nothing"));
    assert!(matches!(damaged, Err(ItemsError::Malformed(_))));
    // A test is a program too. It does not use the library, so it has no items.
    let own = std::fs::read(std::env::current_exe().unwrap()).unwrap();
    assert_eq!(read_items(&own), Err(ItemsError::NoItems));
    for text in ["", "#!/bin/sh", &"\x7fELF".repeat(30)] {
        let err = read_items(text.as_bytes()).unwrap_err();
        assert!(matches!(err, ItemsError::NoProgram(_)), "{err}");
    }
}

/// Every byte of the headers and items can be wrong, and the file can end anywhere.
#[test]
fn a_damaged_program_is_an_error_and_never_a_panic() {
    let good = elf("frt_items", &items());
    let expected = read_items(&good).unwrap();
    for end in 0..good.len() {
        read_items(&good[..end]).unwrap_err();
    }
    let mut same = 0;
    for at in 0..good.len() {
        for value in [0, 1, 0x40, 0x7f, 0x80, 0xff] {
            let mut changed = good.clone();
            changed[at] = value;
            same += usize::from(read_items(&changed).is_ok_and(|found| found == expected));
        }
    }
    // Most of the header does not matter here.
    assert!(same < good.len() * 6);
}

/// One item of each kind, and some that are there twice.
fn every_kind() -> Vec<Vec<u8>> {
    macro_rules! encode {
        ($($item:expr),* $(,)?) => {
            vec![$({
                const ITEM: Item<'_> = $item;
                ITEM.encode::<{ ITEM.size() }>().to_vec()
            }),*]
        };
    }
    const SCHEMA: &str = "0123456789abcdef";
    const FILE: &str = "src/main.rs";
    encode![
        Item::Library,
        Item::Query {
            is_live: true,
            schema: SCHEMA,
            name: "Open",
            file: FILE,
            line: 4,
            sql: "SELECT id, title FROM tasks WHERE space = $1",
            params: &[Type::UInt64],
        },
        Item::Query {
            is_live: false,
            schema: SCHEMA,
            name: "Größe",
            file: FILE,
            line: 9,
            sql: "SELECT count(*) AS n FROM tasks",
            params: &[],
        },
        Item::Statement {
            schema: SCHEMA,
            command: "clean_up",
            file: FILE,
            line: 20,
            sql: "DELETE FROM tasks WHERE done AND owner = $1 AND title = $2",
            params: &[Type::Int64, Type::Text],
        },
        Item::Row {
            schema: SCHEMA,
            table: "tasks",
            columns: &[
                ("space", Type::UInt64),
                ("id", Type::UInt64),
                ("title", Type::Text),
            ],
            key: &[0, 1],
        },
        Item::Columns {
            action: Action::Update,
            schema: SCHEMA,
            table: "tasks",
            columns: &["title"],
        },
        Item::Columns {
            action: Action::Insert,
            schema: SCHEMA,
            table: "tasks",
            columns: &["space", "id", "title"],
        },
        Item::Delete {
            schema: SCHEMA,
            table: "tasks",
        },
        Item::Command {
            name: "clean_up",
            file: FILE,
            line: 19,
            calls: &[("delete", 21), ("title", 22)],
        },
        Item::Unused,
    ]
}

struct Random(u64);

impl Random {
    fn below(&mut self, end: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % end as u64) as usize
    }
}

/// The program comes from a stranger's build, so its section can contain anything. Whatever can be
/// read has queries that can be numbered, and always the same ones.
#[test]
fn a_hundred_thousand_changed_sections_never_panic() {
    let kinds = every_kind();
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    let (mut accepted, mut different) = (0, 0);
    let expected = Program::read(&kinds.concat()).unwrap();
    assert!(expected.has_library && expected.has_unused);
    for _ in 0..100_000 {
        // Other items, in another order.
        let mut items = kinds.clone();
        for _ in 0..random.below(4) {
            let (a, b) = (random.below(items.len()), random.below(items.len()));
            match random.below(3) {
                0 => items.swap(a, b),
                1 => items.push(items[a].clone()),
                _ if items.len() > 1 => _ = items.remove(a),
                _ => {}
            }
        }
        let gap = random.below(3);
        let mut section: Vec<u8> = Vec::new();
        for item in &items {
            section.extend(item);
            section.resize(section.len() + gap, 0);
        }
        // Other bytes.
        for _ in 0..random.below(4) {
            let at = random.below(section.len().max(1));
            let size = section.len();
            let end = size.min(at + 1 + random.below(12));
            match random.below(6) {
                _ if at >= size => {}
                0 => section[at] = random.below(256) as u8,
                1 => section[at] ^= 1 << random.below(8),
                // A length is probably among them.
                2 if at + 4 <= size => {
                    let numbers = [0, 1, size as u32, u32::MAX, u32::MAX - 3, 1 << 31];
                    let number = numbers[random.below(numbers.len())];
                    section[at..at + 4].copy_from_slice(&number.to_le_bytes());
                }
                3 => drop(section.drain(at..end)),
                4 => {
                    let copy = section[at..end].to_vec();
                    let to = random.below(size);
                    section.splice(to..to, copy).for_each(drop);
                }
                _ => section.truncate(at),
            }
        }
        // The same as a program, whose headers say where the section is.
        let found = read_items(&elf("frt_items", &section));
        assert_eq!(
            found,
            Program::read(&section).map_err(ItemsError::Malformed)
        );
        let Ok(found) = found else { continue };
        accepted += 1;
        different += usize::from(found != expected);
        for database in found.databases.values() {
            let numbered = database.numbered();
            for (list, queries) in [
                (&numbered.live, &database.live),
                (&numbered.statements, &database.statements),
            ] {
                assert!(list.is_sorted_by(|a, b| a < b), "{list:?}");
                assert!(queries.iter().all(|query| list.contains(&query.sql)));
            }
        }
    }
    // Both must occur often, or this proves nothing.
    assert!((20_000..90_000).contains(&accepted), "{accepted}");
    assert!(different > 10_000, "{different}");
}
