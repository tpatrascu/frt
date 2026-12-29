//! What a program says about itself.
//!
//! The macros write an [`Item`] for each query, each SQL statement and each function for a column,
//! and the code that uses it refers to it. The linker leaves out whatever nobody can reach, so the
//! rest is what the app needs. `frt build` reads it from the finished program, and the program
//! itself at its start.
//!
//! Both must come to the same [numbers](Program::numbered) for the queries, so everything about that
//! is here, in a small crate without dependencies.
//!
//! All items are in one section of the program, one after the other. Each says its length:
//!
//! ```text
//! magic "\xF7FRT" | length of everything, u32 | kind, u8 | fields
//! ```
//!
//! A number is little-endian. A text is its length as u32 and its bytes, and a list its length and
//! its elements. The linker may put zeros between items.

mod program;
mod read;

pub use program::{Actions, Command, Database, Numbered, Place, Program, Query, Row, Sql};
pub use read::Malformed;

/// The name of the section. The linker makes symbols for its start and its end only if this could be
/// a name in C.
pub const SECTION: &str = "frt_items";

pub(crate) const MAGIC: [u8; 4] = *b"\xF7FRT";
/// Changed whenever something else is written, since both sides must agree.
pub(crate) const VERSION: u8 = 1;
/// Magic, length and kind.
pub(crate) const HEADER: usize = 9;

pub(crate) mod kind {
    pub const LIBRARY: u8 = 1;
    pub const UNUSED: u8 = 2;
    pub const QUERY: u8 = 3;
    pub const STATEMENT: u8 = 4;
    pub const ROW: u8 = 5;
    pub const COLUMNS: u8 = 6;
    pub const DELETE: u8 = 7;
    pub const COMMAND: u8 = 8;
}

/// The type of a column or parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Type {
    Bool,
    Int32,
    Int64,
    UInt64,
    Float32,
    Float64,
    Timestamp,
    Text,
    Bytes,
}

impl Type {
    pub const ALL: [Self; 9] = [
        Self::Bool,
        Self::Int32,
        Self::Int64,
        Self::UInt64,
        Self::Float32,
        Self::Float64,
        Self::Timestamp,
        Self::Text,
        Self::Bytes,
    ];
}

/// What a function does with a column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Action {
    Read,
    Insert,
    /// The app gets the value too, for example after a conflict, so it reads the column as well.
    Update,
}

impl Action {
    pub(crate) const ALL: [Self; 3] = [Self::Read, Self::Insert, Self::Update];
}

/// One entry. `schema` is always the id of the `schema.sql`, a hash of its text. It stands for the
/// database, because each crate of an app can have another path to the same file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item<'a> {
    /// In every program with the library.
    Library,
    /// Nobody uses it. If a program has it, the linker has not left out anything.
    Unused,
    /// `query!` or `live_query!`
    Query {
        is_live: bool,
        schema: &'a str,
        name: &'a str,
        file: &'a str,
        line: u32,
        sql: &'a str,
        params: &'a [Type],
    },
    /// `tx.sql("...")`
    Statement {
        schema: &'a str,
        command: &'a str,
        file: &'a str,
        line: u32,
        sql: &'a str,
        params: &'a [Type],
    },
    /// A row of this table is read by its key.
    Row {
        schema: &'a str,
        table: &'a str,
        columns: &'a [(&'a str, Type)],
        /// Positions in `columns`.
        key: &'a [u32],
    },
    /// With [`Action::Update`] and no columns, a row is only compared with what was read.
    Columns {
        action: Action,
        schema: &'a str,
        table: &'a str,
        columns: &'a [&'a str],
    },
    /// Rows of this table are deleted by their key.
    Delete { schema: &'a str, table: &'a str },
    /// `#[command]`. Only for the report, which names the commands that need something.
    Command {
        name: &'a str,
        file: &'a str,
        line: u32,
        /// The functions that its text calls, with their lines.
        calls: &'a [(&'a str, u32)],
    },
}

impl Item<'_> {
    const fn kind(&self) -> u8 {
        match self {
            Self::Library => kind::LIBRARY,
            Self::Unused => kind::UNUSED,
            Self::Query { .. } => kind::QUERY,
            Self::Statement { .. } => kind::STATEMENT,
            Self::Row { .. } => kind::ROW,
            Self::Columns { .. } => kind::COLUMNS,
            Self::Delete { .. } => kind::DELETE,
            Self::Command { .. } => kind::COMMAND,
        }
    }

    /// The length of [`encode`](Self::encode).
    pub const fn size(&self) -> usize {
        self.write(Writer {
            bytes: [],
            at: HEADER,
        })
        .at
    }

    /// The bytes for the program. This runs in the compiler.
    ///
    /// # Panics
    ///
    /// If `N` is not the [`size`](Self::size).
    pub const fn encode<const N: usize>(&self) -> [u8; N] {
        let mut bytes = [0; N];
        let mut at = 0;
        while at < 4 {
            bytes[at] = MAGIC[at];
            bytes[4 + at] = (N as u32).to_le_bytes()[at];
            at += 1;
        }
        bytes[8] = self.kind();
        let end = self.write(Writer { bytes, at: HEADER });
        assert!(end.at == N, "the size is wrong");
        end.bytes
    }

    const fn write<const N: usize>(&self, to: Writer<N>) -> Writer<N> {
        match *self {
            Self::Library => to.byte(VERSION),
            Self::Unused => to,
            Self::Query {
                is_live,
                schema,
                name,
                file,
                line,
                sql,
                params,
            } => to
                .byte(is_live as u8)
                .text(schema)
                .text(name)
                .text(file)
                .number(line)
                .text(sql)
                .types(params),
            Self::Statement {
                schema,
                command,
                file,
                line,
                sql,
                params,
            } => to
                .text(schema)
                .text(command)
                .text(file)
                .number(line)
                .text(sql)
                .types(params),
            Self::Row {
                schema,
                table,
                columns,
                key,
            } => {
                let mut to = to.text(schema).text(table).number(columns.len() as u32);
                let mut no = 0;
                while no < columns.len() {
                    to = to.text(columns[no].0).byte(columns[no].1 as u8);
                    no += 1;
                }
                to = to.number(key.len() as u32);
                no = 0;
                while no < key.len() {
                    to = to.number(key[no]);
                    no += 1;
                }
                to
            }
            Self::Columns {
                action,
                schema,
                table,
                columns,
            } => {
                let to = to.byte(action as u8).text(schema).text(table);
                let mut to = to.number(columns.len() as u32);
                let mut no = 0;
                while no < columns.len() {
                    to = to.text(columns[no]);
                    no += 1;
                }
                to
            }
            Self::Delete { schema, table } => to.text(schema).text(table),
            Self::Command {
                name,
                file,
                line,
                calls,
            } => {
                let to = to.text(name).text(file).number(line);
                let mut to = to.number(calls.len() as u32);
                let mut no = 0;
                while no < calls.len() {
                    to = to.text(calls[no].0).number(calls[no].1);
                    no += 1;
                }
                to
            }
        }
    }
}

/// Without room, it only counts.
struct Writer<const N: usize> {
    bytes: [u8; N],
    at: usize,
}

impl<const N: usize> Writer<N> {
    const fn byte(mut self, byte: u8) -> Self {
        if N > 0 {
            self.bytes[self.at] = byte;
        }
        self.at += 1;
        self
    }

    const fn all(mut self, bytes: &[u8]) -> Self {
        let mut no = 0;
        while no < bytes.len() {
            self = self.byte(bytes[no]);
            no += 1;
        }
        self
    }

    const fn number(self, number: u32) -> Self {
        self.all(&number.to_le_bytes())
    }

    const fn text(self, text: &str) -> Self {
        self.number(text.len() as u32).all(text.as_bytes())
    }

    const fn types(mut self, types: &[Type]) -> Self {
        self = self.number(types.len() as u32);
        let mut no = 0;
        while no < types.len() {
            self = self.byte(types[no] as u8);
            no += 1;
        }
        self
    }
}
