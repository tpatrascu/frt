//! Commands that did not count in the end.

use std::any::Any;
use std::fmt;
use std::rc::Rc;

use frt_app::Command;
use frt_store::schema::StoreSchema;
use frt_sync::apply::{Problem, Reason as SyncReason, Refusal};
use frt_sync::schema::{ColumnNo, TableNo};

/// A command that a device has saved, but the home has put after something that it does not fit.
#[derive(Clone)]
pub struct Conflict {
    pub space: u64,
    /// Its number among the changes of the device in this space.
    pub number: u64,
    /// The table that the reason is about.
    pub table: Option<String>,
    pub reason: Reason,
    /// The command with its values, such as `claim_task(me: 2)`.
    pub text: String,
    pub(crate) command: Option<Rc<dyn Any>>,
}

/// Why a command did not count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reason {
    /// The row to change is gone.
    Missing,
    /// The row to insert exists.
    Exists,
    /// The column has another value than the one that the command has read.
    Changed { column: String },
    /// Another row has the same values in these columns, which must be unique together.
    Taken { columns: Vec<String> },
    /// The sum is not possible.
    CannotAdd { column: String },
    /// The person may no longer write.
    NotAllowed,
    /// A mistake in the store or the library, because this device should have noticed it.
    Invalid,
}

impl Conflict {
    /// The command itself, if it is one of this type.
    pub fn command<C: Command>(&self) -> Option<&C> {
        self.command.as_deref()?.downcast_ref()
    }

    pub(crate) fn new(
        schema: &StoreSchema,
        (space, number): (u64, u64),
        refusal: Option<Refusal>,
        command: Option<(Rc<dyn Any>, String)>,
    ) -> Self {
        let table = refusal.and_then(|refusal| refusal.table);
        let reason = refusal.map_or(Reason::NotAllowed, |refusal| {
            reason(schema, table, refusal.reason)
        });
        let table = table.and_then(|no| schema.tables().table(no));
        let (command, text) = match command {
            Some((command, text)) => (Some(command), text),
            None => (None, "a decision about members".into()),
        };
        Self {
            space,
            number,
            table: table.map(|table| table.name.clone()),
            reason,
            text,
            command,
        }
    }
}

fn reason(schema: &StoreSchema, table: Option<TableNo>, reason: SyncReason) -> Reason {
    let table = table.and_then(|no| schema.tables().table(no));
    let name = |no: ColumnNo| {
        let column = table.and_then(|table| table.columns.get(usize::from(no.0)));
        column.map_or(String::new(), |column| column.name.clone())
    };
    match reason {
        SyncReason::Step { problem, .. } => match problem {
            Problem::RowMissing => Reason::Missing,
            Problem::RowExists => Reason::Exists,
            Problem::NotExpected(no) => Reason::Changed { column: name(no) },
            Problem::AddToNull(no) | Problem::AddOverflow(no) => {
                Reason::CannotAdd { column: name(no) }
            }
            Problem::WrongType(_) | Problem::TooLong(_) | Problem::NullNotAllowed(_) => {
                Reason::Invalid
            }
        },
        SyncReason::UniqueTaken(no) => {
            let index = schema.tables().index(no);
            let columns = index.map_or(&[][..], |index| &index.columns);
            Reason::Taken {
                columns: columns.iter().map(|&no| name(no)).collect(),
            }
        }
        SyncReason::NotAllowed => Reason::NotAllowed,
        SyncReason::RowsTooLarge { .. } | SyncReason::OtherSpace { .. } => Reason::Invalid,
    }
}

impl fmt::Display for Conflict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let table = self.table.as_deref().unwrap_or_default();
        write!(f, "{} did not count: ", self.text)?;
        match &self.reason {
            Reason::Missing => write!(f, "the row in '{table}' is gone"),
            Reason::Exists => write!(f, "the row in '{table}' exists already"),
            Reason::Changed { column } => {
                write!(f, "'{column}' in '{table}' has changed meanwhile")
            }
            Reason::Taken { columns } => {
                let columns = columns.join(", ");
                write!(f, "another row in '{table}' has the same {columns}")
            }
            Reason::CannotAdd { column } => {
                write!(f, "the sum for '{column}' in '{table}' is not possible")
            }
            Reason::NotAllowed => f.write_str("this is not allowed"),
            Reason::Invalid => f.write_str("the change is wrong in itself"),
        }
    }
}

/// `assert_eq!` shows it.
impl fmt::Debug for Conflict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self}")
    }
}
