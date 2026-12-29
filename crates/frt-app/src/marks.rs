//! What a program says about itself: its queries, and which columns its commands use.
//!
//! The macros write an [`Item`] at each place that matters, and code that runs there refers to it. The
//! linker leaves out code that nobody can reach, and its items with it. So `frt build` finds exactly
//! what the app needs in the finished program, and the program finds the same at its start. That is
//! how both know the number of each query.
//!
//! This only works completely with the profile of `frt build`. A program for tests also has what
//! nobody uses, and simply gets more queries.

use std::sync::OnceLock;

use fdb_query::types::DataType;
use frt_items::{Database, Item, Numbered, Program, Type};

use crate::backend::Statement;
use crate::query::QueryInfo;

/// Put an item into the program, if the code around it can run. A macro of this crate can contain the
/// `unsafe` that the linker needs, also in an app that forbids it.
#[doc(hidden)]
#[macro_export]
macro_rules! __item {
    ($item:expr) => {{
        const ITEM: $crate::private::Item<'static> = $item;
        // SAFETY: no other code has this section, and all items in it begin with their length.
        #[unsafe(link_section = "frt_items")]
        static BYTES: [u8; ITEM.size()] = ITEM.encode();
        $crate::private::refer(&BYTES);
    }};
}

/// Without this, the compiler would see that nobody needs the bytes.
#[inline]
pub fn refer(bytes: &'static [u8]) {
    if let Some(first) = bytes.first() {
        // SAFETY: a reference can be read.
        _ = unsafe { std::ptr::read_volatile(first) };
    }
}

/// Everything that this program says about itself.
pub fn program() -> &'static Program {
    static PROGRAM: OnceLock<Program> = OnceLock::new();
    PROGRAM.get_or_init(|| {
        // Without any item, there would be no section.
        __item!(Item::Library);
        let read = Program::read(section());
        read.unwrap_or_else(|err| panic!("the list of queries in this program is damaged: {err}"))
    })
}

/// Nobody calls this. If its item is in a program, the linker has kept too much.
#[inline(never)]
pub fn unused() {
    __item!(Item::Unused);
}

fn section() -> &'static [u8] {
    // The linker sets these to the start and the end of the section.
    unsafe extern "C" {
        #[link_name = "__start_frt_items"]
        static START: u8;
        #[link_name = "__stop_frt_items"]
        static STOP: u8;
    }
    // SAFETY: everything between them is loaded with the program and never changes.
    unsafe {
        let (start, stop) = (&raw const START, &raw const STOP);
        std::slice::from_raw_parts(start, stop.offset_from_unsigned(start))
    }
}

/// The numbers under which the store knows the queries of a database.
#[derive(Debug, Clone, Default)]
pub struct Numbers {
    database: Database,
    numbered: Numbered,
}

impl From<Database> for Numbers {
    fn from(database: Database) -> Self {
        let numbered = database.numbered();
        Self { database, numbered }
    }
}

impl Numbers {
    /// Those of this program, for the database with this id. `schema!` has it in its constant
    /// `SCHEMA`.
    pub fn of_program(schema: &str) -> Self {
        let database = program().databases.get(schema);
        database.cloned().unwrap_or_default().into()
    }

    /// All queries, in the order of their numbers.
    pub fn all(&self) -> &Numbered {
        &self.numbered
    }

    /// A `query!`
    pub fn query(&self, query: &QueryInfo) -> Option<usize> {
        find(&self.numbered.queries, query.sql, query.params)
    }

    /// A `live_query!`
    pub fn live(&self, query: &QueryInfo) -> Option<usize> {
        find(&self.numbered.live, query.sql, query.params)
    }

    pub fn statement(&self, statement: &Statement) -> Option<usize> {
        find(&self.numbered.statements, statement.sql, statement.params)
    }

    /// The query that reads a row by its key, and the positions of its columns in the table.
    pub fn row(&self, table: &str) -> Option<(usize, Vec<usize>)> {
        let sql = self.database.lookup(table)?;
        let number = Numbered::find(&self.numbered.queries, &sql.text, &sql.params)?;
        Some((number, self.database.lookup_columns(table)))
    }
}

fn find(list: &[frt_items::Sql], text: &str, params: &[DataType]) -> Option<usize> {
    let params: Vec<_> = params.iter().map(|&ty| item_type(ty)).collect();
    Numbered::find(list, text, &params)
}

pub(crate) fn item_type(data_type: DataType) -> Type {
    match data_type {
        DataType::Bool => Type::Bool,
        DataType::Int32 => Type::Int32,
        DataType::Int64 => Type::Int64,
        DataType::UInt64 => Type::UInt64,
        DataType::Float32 => Type::Float32,
        DataType::Float64 => Type::Float64,
        DataType::Timestamp => Type::Timestamp,
        DataType::VarChar => Type::Text,
        DataType::VarBytes => Type::Bytes,
        DataType::List { .. } => unreachable!("arrays are refused by the macros"),
    }
}
