//! Reads the items of programs, also of damaged ones.

use frt_items::Item;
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
