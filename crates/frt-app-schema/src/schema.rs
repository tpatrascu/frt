//! The tables that an app declares in its `schema.sql`.

use fdb_query::local::LocalTable;
use fdb_query::types::{self, DataType, Value};

use crate::error::Result;
use crate::params::ParamType;
use crate::parse;

/// The id of a `schema.sql`, which stands for its database in the [items](frt_items) of a program.
pub fn schema_id(text: &str) -> String {
    blake3::hash(text.as_bytes()).to_hex()[..32].to_owned()
}

/// All tables of an app, in the order of `schema.sql`.
#[derive(Debug, Clone, PartialEq)]
pub struct AppSchema {
    pub(crate) tables: Vec<TableDef>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TableDef {
    pub name: String,
    pub columns: Vec<ColumnDef>,
    /// Positions of the columns of the primary key.
    pub key: Vec<usize>,
    /// Columns whose values, taken together, belong to at most one row. Without the primary key.
    pub unique: Vec<Vec<usize>>,
    pub sync: SyncMode,
    /// Whether it can have so many rows that a live query must name a `window:`.
    pub large: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ColumnDef {
    pub name: String,
    pub data_type: DataType,
    pub nullable: bool,
    /// A row without a value for this column gets this one. Without a default, it gets `NULL`, or
    /// is refused if the column cannot be `NULL`.
    pub default: Option<Value>,
    /// The `N` of `VARCHAR(N)`. It counts bytes, since fdb limits the bytes of a key.
    pub max_bytes: Option<u32>,
}

/// How the changes of several devices come together, from `WITH (sync = '...')`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SyncMode {
    /// `ordered`: one order of changes for everybody, and conflicts are shown.
    #[default]
    Ordered,
    /// `merge:...`: changes never conflict.
    Merge(Merge),
    /// `app`: the app applies the messages of other devices itself.
    App,
    /// `none`: the rows stay on this device.
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Merge {
    Counter,
    Set,
    Field,
    Text,
}

impl SyncMode {
    pub(crate) const ALL: [Self; 7] = [
        Self::Ordered,
        Self::Merge(Merge::Counter),
        Self::Merge(Merge::Set),
        Self::Merge(Merge::Field),
        Self::Merge(Merge::Text),
        Self::App,
        Self::None,
    ];

    /// As it is written in `schema.sql`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Ordered => "ordered",
            Self::Merge(Merge::Counter) => "merge:counter",
            Self::Merge(Merge::Set) => "merge:set",
            Self::Merge(Merge::Field) => "merge:field",
            Self::Merge(Merge::Text) => "merge:text",
            Self::App => "app",
            Self::None => "none",
        }
    }

    /// Whether other devices can get the rows.
    pub fn is_shared(self) -> bool {
        self != Self::None
    }
}

impl AppSchema {
    /// Read the text of a `schema.sql`. It consists of `CREATE TABLE` statements.
    pub fn parse(text: &str) -> Result<Self> {
        parse::schema(text)
    }

    pub fn tables(&self) -> &[TableDef] {
        &self.tables
    }

    /// Names are compared as fdb does it: a name without quotes must be passed in lower case.
    pub fn table(&self, name: &str) -> Option<&TableDef> {
        self.tables.iter().find(|table| table.name == name)
    }

    /// The tables for [`LocalQuery::new`](fdb_query::local::LocalQuery::new).
    pub fn local_tables(&self) -> Vec<LocalTable> {
        self.tables.iter().map(TableDef::local_table).collect()
    }
}

impl TableDef {
    pub fn column(&self, name: &str) -> Option<&ColumnDef> {
        self.columns.iter().find(|column| column.name == name)
    }

    pub fn key_columns(&self) -> impl Iterator<Item = &ColumnDef> {
        self.key.iter().map(|&no| &self.columns[no])
    }

    /// The type of a parameter that is a key of this table, such as `$list` with `$list.space`.
    pub fn key_type(&self) -> ParamType {
        let fields = self.key_columns();
        ParamType::Fields(
            fields
                .map(|column| (column.name.clone(), column.data_type))
                .collect(),
        )
    }

    pub fn local_table(&self) -> LocalTable {
        let columns = self.columns.iter().map(|column| types::ColumnDef {
            name: column.name.clone(),
            data_type: column.data_type,
            nullable: column.nullable,
            default: column.default.clone(),
        });
        LocalTable::new(self.name.clone(), columns.collect())
    }
}
