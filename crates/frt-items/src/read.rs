//! Reads the items of a program. It can come from anybody, so nothing is believed.

use std::fmt;

use crate::program::{Command, Place, Program, Query, Row, Sql};
use crate::{Action, HEADER, MAGIC, Type, VERSION, kind};

/// The section is not a list of items.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Malformed {
    /// Where the item begins in the section.
    pub at: usize,
    pub reason: &'static str,
}

impl fmt::Display for Malformed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the item at byte {} {}", self.at, self.reason)
    }
}

impl std::error::Error for Malformed {}

type Result<T> = std::result::Result<T, &'static str>;

impl Program {
    /// Read all items of the section.
    pub fn read(section: &[u8]) -> std::result::Result<Self, Malformed> {
        let mut program = Self::default();
        let mut at = 0;
        while at < section.len() {
            if section[at] == 0 {
                at += 1;
                continue;
            }
            let item = item(&section[at..]);
            let length = item.and_then(|(kind, fields)| {
                program.add(kind, Reader(fields))?;
                Ok(HEADER + fields.len())
            });
            at += length.map_err(|reason| Malformed { at, reason })?;
        }
        Ok(program)
    }

    fn add(&mut self, kind: u8, mut from: Reader<'_>) -> Result<()> {
        match kind {
            kind::LIBRARY => {
                if from.byte()? != VERSION {
                    return Err("is from another version of the library");
                }
                self.has_library = true;
            }
            kind::UNUSED => self.has_unused = true,
            kind::QUERY => {
                let is_live = from.one_of(&[false, true])?;
                let database = self.database(from.text()?);
                let queries = match is_live {
                    true => &mut database.live,
                    false => &mut database.queries,
                };
                queries.insert(from.query()?);
            }
            kind::STATEMENT => {
                let database = self.database(from.text()?);
                database.statements.insert(from.query()?);
            }
            kind::ROW => {
                let database = self.database(from.text()?);
                let table = from.text()?.to_owned();
                let row = from.row()?;
                let other = database.rows.entry(table).or_insert_with(|| row.clone());
                if *other != row {
                    return Err("describes a table in another way than the one before");
                }
            }
            kind::COLUMNS => {
                let action = from.one_of(&Action::ALL)?;
                let database = self.database(from.text()?);
                let actions = database.tables.entry(from.text()?.into()).or_default();
                let columns = from.list(|from| Ok(from.text()?.to_owned()))?;
                actions.check |= action == Action::Update && columns.is_empty();
                actions.columns(action).extend(columns);
            }
            kind::DELETE => {
                let database = self.database(from.text()?);
                let actions = database.tables.entry(from.text()?.into()).or_default();
                actions.delete = true;
            }
            kind::COMMAND => {
                self.commands.insert(Command {
                    name: from.text()?.into(),
                    place: from.place()?,
                    calls: from.list(|from| Ok((from.text()?.to_owned(), from.number()?)))?,
                });
            }
            _ => return Err("has an unknown kind"),
        }
        match from.0 {
            [] => Ok(()),
            _ => Err("is longer than its content"),
        }
    }

    fn database(&mut self, schema: &str) -> &mut crate::Database {
        self.databases.entry(schema.into()).or_default()
    }
}

/// The kind and the fields of the first item.
fn item(bytes: &[u8]) -> Result<(u8, &[u8])> {
    let Some((magic, rest)) = bytes.split_first_chunk() else {
        return Err("is cut off");
    };
    if *magic != MAGIC {
        return Err("does not begin like one");
    }
    let mut from = Reader(rest);
    let length = from.number()? as usize;
    let kind = from.byte()?;
    let fields = length.checked_sub(HEADER).ok_or("is too short")?;
    Ok((kind, from.0.get(..fields).ok_or("is cut off")?))
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(count).ok_or("is cut off")?;
        self.0 = rest;
        Ok(taken)
    }

    fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn number(&mut self) -> Result<u32> {
        let (number, rest) = self.0.split_first_chunk().ok_or("is cut off")?;
        self.0 = rest;
        Ok(u32::from_le_bytes(*number))
    }

    fn text(&mut self) -> Result<&'a str> {
        let length = self.number()? as usize;
        str::from_utf8(self.take(length)?).map_err(|_| "has a text that is not UTF-8")
    }

    fn list<T>(&mut self, mut one: impl FnMut(&mut Self) -> Result<T>) -> Result<Vec<T>> {
        let count = self.number()?;
        // Each needs at least one byte. So a wrong number ends early, and takes no memory.
        (0..count).map(|_| one(self)).collect()
    }

    fn one_of<T: Copy>(&mut self, all: &[T]) -> Result<T> {
        let no = usize::from(self.byte()?);
        all.get(no).copied().ok_or("has an unknown value")
    }

    fn data_type(&mut self) -> Result<Type> {
        self.one_of(&Type::ALL)
    }

    fn place(&mut self) -> Result<Place> {
        Ok(Place {
            file: self.text()?.into(),
            line: self.number()?,
        })
    }

    fn row(&mut self) -> Result<Row> {
        let columns = self.list(|from| Ok((from.text()?.to_owned(), from.data_type()?)))?;
        let key = self.list(|from| {
            let column = from.number()? as usize;
            (column < columns.len())
                .then_some(column)
                .ok_or("has a key without a column")
        })?;
        match key[..] {
            [] => Err("has no key"),
            _ => Ok(Row { columns, key }),
        }
    }

    fn query(&mut self) -> Result<Query> {
        let name = self.text()?.into();
        let place = self.place()?;
        let text = self.text()?.into();
        let params = self.list(Self::data_type)?;
        Ok(Query {
            sql: Sql { text, params },
            name,
            place,
        })
    }
}
