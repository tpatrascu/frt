use super::*;
use crate::Item;

const PATH: &str = "schema.sql";

macro_rules! bytes {
    ($($item:expr),* $(,)?) => {{
        let mut all = Vec::new();
        $({
            const ITEM: Item<'_> = $item;
            const BYTES: [u8; ITEM.size()] = ITEM.encode();
            all.push(BYTES.to_vec());
        })*
        all
    }};
}

const fn query(is_live: bool, sql: &'static str, params: &'static [Type]) -> Item<'static> {
    Item::Query {
        is_live,
        schema: PATH,
        name: "Open",
        file: "src/a.rs",
        line: 7,
        sql,
        params,
    }
}

const fn columns(action: Action, columns: &'static [&'static str]) -> Item<'static> {
    Item::Columns {
        action,
        schema: PATH,
        table: "tasks",
        columns,
    }
}

/// One of each kind, and some more.
fn all() -> Vec<Vec<u8>> {
    bytes![
        Item::Library,
        query(true, "SELECT b", &[Type::Int64]),
        query(true, "SELECT a", &[Type::Text]),
        query(true, "SELECT a", &[Type::Bytes, Type::Bool]),
        query(false, "SELECT z", &[]),
        Item::Statement {
            schema: PATH,
            command: "sweep",
            file: "src/c.rs",
            line: 70_000,
            sql: "DELETE FROM tasks",
            params: &[],
        },
        Item::Row {
            schema: PATH,
            table: "tasks",
            columns: &[
                ("title", Type::Text),
                ("id", Type::Bytes),
                ("no \"1\"", Type::Int32),
                ("done", Type::Bool)
            ],
            key: &[2, 1],
        },
        columns(Action::Read, &["done"]),
        columns(Action::Insert, &["id", "title"]),
        columns(Action::Update, &["done"]),
        Item::Delete {
            schema: PATH,
            table: "tasks",
        },
        Item::Command {
            name: "sweep",
            file: "src/c.rs",
            line: 69_999,
            calls: &[("done", 70_001)],
        },
    ]
}

#[test]
fn a_program_is_read_as_it_was_written() {
    let program = Program::read(&all().concat()).unwrap();
    assert!(program.has_library && !program.has_unused);
    let database = &program.databases[PATH];
    assert_eq!(database.queries.len(), 1);
    let tasks = &database.tables["tasks"];
    assert!(tasks.delete && tasks.read.contains("done"));
    assert_eq!(tasks.insert.len(), 2);
    let statement = database.statements.first().unwrap();
    assert_eq!(statement.place.to_string(), "src/c.rs:70000");
    let command = program.commands.first().unwrap();
    assert_eq!(command.calls, [("done".to_owned(), 70_001)]);

    // Unlike in the table, `title` is not read by anybody. The key has its own order.
    let sql = |text: &str, params: &[Type]| Sql {
        text: text.into(),
        params: params.into(),
    };
    let numbered = database.numbered();
    let lookup =
        r#"SELECT "id", "no ""1""", "done" FROM "tasks" WHERE "no ""1""" = $1 AND "id" = $2"#;
    assert_eq!(
        numbered.queries,
        [
            sql(lookup, &[Type::Int32, Type::Bytes]),
            sql("SELECT z", &[])
        ]
    );
    assert_eq!(database.lookup_columns("tasks"), [1, 2, 3]);
    let find = |params: &[Type]| Numbered::find(&numbered.live, "SELECT a", params);
    assert_eq!(find(&[Type::Bytes, Type::Bool]), Some(1));
    assert_eq!(find(&[Type::Bool]), None);
    // With the same text, the types decide.
    assert_eq!(
        numbered.live,
        [
            sql("SELECT a", &[Type::Text]),
            sql("SELECT a", &[Type::Bytes, Type::Bool]),
            sql("SELECT b", &[Type::Int64]),
        ]
    );
}

/// The linker can put the items in any order, with zeros between them, and more than once.
#[test]
fn the_order_does_not_matter() {
    let mut items = all();
    let expected = Program::read(&items.concat()).unwrap();
    for round in 0..items.len() {
        items.rotate_left(1);
        let zeros = vec![0; round];
        let mut section = items.join(&zeros[..]);
        section.extend(&items[round]);
        section.extend(&zeros);
        assert_eq!(Program::read(&section).unwrap(), expected);
    }
}

#[test]
fn damaged_items_are_errors_and_never_a_panic() {
    let items = all();
    for item in &items {
        for end in 1..item.len() {
            Program::read(&item[..end]).unwrap_err();
        }
        for at in 0..item.len() {
            for byte in [0, 1, 0x7f, 0x80, 0xff] {
                let mut changed = item.clone();
                changed[at] = byte;
                _ = Program::read(&changed);
            }
        }
        // A length that includes the next item.
        let mut longer = item.clone();
        longer[4] += 1;
        longer.push(0);
        Program::read(&longer).unwrap_err();
    }
    // A list says that it is huge.
    let mut list = items[8].clone();
    let at = list.len() - "id".len() - "title".len() - 3 * 4;
    assert_eq!(list[at], 2);
    list[at..at + 4].fill(0xff);
    Program::read(&list).unwrap_err();

    // Two versions of a table in one program.
    let other = bytes![Item::Row {
        schema: PATH,
        table: "tasks",
        columns: &[("id", Type::Bytes)],
        key: &[0],
    }];
    let both = [items[6].clone(), other[0].clone()].concat();
    let err = Program::read(&both).unwrap_err();
    assert_eq!(err.at, items[6].len());
}
