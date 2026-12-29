//! Between the messages of [`crate::proto`] and what the store works with.

use frt_ipc::{Error, HEADER_LEN};
use frt_sync::change::Op;
use frt_sync::value::{Key, Row, Value};

use crate::answer::Answer;
use crate::batch::{
    BatchStep, ChangeBatch, ChangedRow, Conflict, ConflictKind, CurrentRow, Previewed, Reject,
    RowStep, Submitted,
};
use crate::proto::{self, DatabasePreviewReply, DatabaseSubmitReply};

/// Both have the same variants, and both must stay complete.
macro_rules! same {
    ($one:path, $other:path, $($name:ident $(($field:ident))?),* $(,)?) => {
        impl From<$one> for $other {
            fn from(value: $one) -> Self {
                use $one as One;
                match value {
                    $(One::$name $(($field))? => <$other>::$name $(($field))?,)*
                }
            }
        }

        impl From<$other> for $one {
            fn from(value: $other) -> Self {
                use $other as Other;
                match value {
                    $(Other::$name $(($field))? => <$one>::$name $(($field))?,)*
                }
            }
        }
    };
}

same!(
    Value,
    proto::Value,
    Null,
    Bool(value),
    Int32(value),
    Int64(value),
    UInt64(value),
    Float32(value),
    Float64(value),
    Timestamp(value),
    Text(value),
    Bytes(value),
);

macro_rules! answers {
    ($other:path) => {
        same!(
            Answer, $other, Denied, NotFound, Invalid, Busy, Conflict, TooLarge, Timeout, Revoked,
            Closed, Internal,
        );
    };
}
answers!(proto::Answer);
answers!(Error);

same!(Op, proto::Op, Insert, Update, Delete);

pub(crate) fn values(values: Vec<proto::Value>) -> Vec<Value> {
    values.into_iter().map(Value::from).collect()
}

pub(crate) fn to_values(values: Vec<Value>) -> Vec<proto::Value> {
    values.into_iter().map(proto::Value::from).collect()
}

fn fields(fields: Vec<proto::Field>) -> Vec<(String, Value)> {
    let fields = fields.into_iter();
    fields
        .map(|field| (field.column, field.value.into()))
        .collect()
}

fn to_fields(fields: Vec<(String, Value)>) -> Vec<proto::Field> {
    let fields = fields.into_iter().map(|(column, value)| proto::Field {
        column,
        value: value.into(),
    });
    fields.collect()
}

pub(crate) fn batch(steps: Vec<proto::BatchStep>) -> ChangeBatch {
    let steps = steps.into_iter().map(|step| match step {
        proto::BatchStep::Row(step) => BatchStep::Row(RowStep {
            table: step.table,
            op: step.op.into(),
            key: values(step.key),
            set: fields(step.set),
            add: (step.add.into_iter())
                .map(|amount| (amount.column, amount.by))
                .collect(),
            expect: fields(step.expect),
        }),
        proto::BatchStep::Sql { statement, params } => BatchStep::Sql {
            statement: statement as usize,
            params: values(params),
        },
    });
    ChangeBatch {
        steps: steps.collect(),
    }
}

/// A number of an app. One that is too large refers to nothing.
fn number(number: usize) -> u32 {
    number.try_into().unwrap_or(u32::MAX)
}

pub(crate) fn to_steps(batch: ChangeBatch) -> Vec<proto::BatchStep> {
    let steps = batch.steps.into_iter().map(|step| match step {
        BatchStep::Row(step) => proto::BatchStep::Row(proto::RowStep {
            table: step.table,
            op: step.op.into(),
            key: to_values(step.key),
            set: to_fields(step.set),
            add: (step.add.into_iter())
                .map(|(column, by)| proto::Amount { column, by })
                .collect(),
            expect: to_fields(step.expect),
        }),
        BatchStep::Sql { statement, params } => proto::BatchStep::Sql {
            statement: number(statement),
            params: to_values(params),
        },
    });
    steps.collect()
}

fn row(row: Option<Vec<proto::Value>>) -> Option<Row> {
    row.map(values)
}

fn to_row(row: Option<Row>) -> Option<Vec<proto::Value>> {
    row.map(to_values)
}

impl From<Conflict> for proto::Conflict {
    fn from(conflict: Conflict) -> Self {
        use proto::ConflictKind as Kind;
        let kind = match conflict.kind {
            ConflictKind::Missing { step } => Kind::Missing { step: number(step) },
            ConflictKind::Exists { step } => Kind::Exists { step: number(step) },
            ConflictKind::NotExpected { step, column } => Kind::NotExpected {
                step: number(step),
                column,
            },
            ConflictKind::Taken { columns } => Kind::Taken { columns },
        };
        let rows = conflict.rows.into_iter().map(|current| proto::CurrentRow {
            table: current.table,
            key: to_values(current.key.0),
            row: to_row(current.row),
        });
        Self {
            kind,
            rows: rows.collect(),
        }
    }
}

impl From<proto::Conflict> for Conflict {
    fn from(conflict: proto::Conflict) -> Self {
        use proto::ConflictKind as Kind;
        let kind = match conflict.kind {
            Kind::Missing { step } => ConflictKind::Missing {
                step: step as usize,
            },
            Kind::Exists { step } => ConflictKind::Exists {
                step: step as usize,
            },
            Kind::NotExpected { step, column } => ConflictKind::NotExpected {
                step: step as usize,
                column,
            },
            Kind::Taken { columns } => ConflictKind::Taken { columns },
        };
        let rows = conflict.rows.into_iter().map(|current| CurrentRow {
            table: current.table,
            key: Key(values(current.key)),
            row: row(current.row),
        });
        Self {
            kind,
            rows: rows.collect(),
        }
    }
}

macro_rules! rejects {
    (
        alone: $($alone:ident),*;
        step: $($step:ident),*;
        column: $($column:ident),*;
    ) => {
        impl From<Reject> for proto::Reject {
            fn from(reject: Reject) -> Self {
                match reject {
                    $(Reject::$alone => Self::$alone,)*
                    $(Reject::$step { step } => Self::$step { step: number(step) },)*
                    $(Reject::$column { step, column } => Self::$column {
                        step: number(step),
                        column,
                    },)*
                }
            }
        }

        impl From<proto::Reject> for Reject {
            fn from(reject: proto::Reject) -> Self {
                match reject {
                    $(proto::Reject::$alone => Self::$alone,)*
                    $(proto::Reject::$step { step } => Self::$step { step: step as usize },)*
                    $(proto::Reject::$column { step, column } => Self::$column {
                        step: step as usize,
                        column,
                    },)*
                }
            }
        }
    };
}

rejects! {
    alone: Denied, Empty, TooLarge, Timeout, Full, SpaceStopped, Forgotten;
    step: UnknownTable, WrongForm, HiddenColumns, DeletesOwnRow, OtherSpace;
    column: UnknownColumn, WrongType, TooLong, NullNotAllowed, AddToNull, AddOverflow;
}

pub(crate) fn submitted(result: Result<Submitted, Answer>) -> DatabaseSubmitReply {
    match result {
        Ok(Submitted::Committed { version, change }) => {
            DatabaseSubmitReply::Committed { version, change }
        }
        Ok(Submitted::Conflict(found)) => DatabaseSubmitReply::Conflict(found.into()),
        Ok(Submitted::Rejected(reject)) => DatabaseSubmitReply::Rejected(reject.into()),
        Err(answer) => DatabaseSubmitReply::Refused(answer.into()),
    }
}

pub(crate) fn from_submitted(reply: DatabaseSubmitReply) -> Result<Submitted, Answer> {
    Ok(match reply {
        DatabaseSubmitReply::Committed { version, change } => {
            Submitted::Committed { version, change }
        }
        DatabaseSubmitReply::Conflict(found) => Submitted::Conflict(found.into()),
        DatabaseSubmitReply::Rejected(reject) => Submitted::Rejected(reject.into()),
        DatabaseSubmitReply::Refused(answer) => return Err(answer.into()),
    })
}

pub(crate) fn previewed(result: Result<Previewed, Answer>) -> DatabasePreviewReply {
    match result {
        Ok(Previewed::Changes(rows)) => {
            let rows = rows.into_iter().map(|changed| proto::ChangedRow {
                table: changed.table,
                key: to_values(changed.key.0),
                old: to_row(changed.old),
                new: to_row(changed.new),
            });
            DatabasePreviewReply::Changes {
                rows: rows.collect(),
            }
        }
        Ok(Previewed::Conflict(found)) => DatabasePreviewReply::Conflict(found.into()),
        Ok(Previewed::Rejected(reject)) => DatabasePreviewReply::Rejected(reject.into()),
        Err(answer) => DatabasePreviewReply::Refused(answer.into()),
    }
}

pub(crate) fn from_previewed(reply: DatabasePreviewReply) -> Result<Previewed, Answer> {
    Ok(match reply {
        DatabasePreviewReply::Changes { rows } => {
            let rows = rows.into_iter().map(|changed| ChangedRow {
                table: changed.table,
                key: Key(values(changed.key)),
                old: row(changed.old),
                new: row(changed.new),
            });
            Previewed::Changes(rows.collect())
        }
        DatabasePreviewReply::Conflict(found) => Previewed::Conflict(found.into()),
        DatabasePreviewReply::Rejected(reject) => Previewed::Rejected(reject.into()),
        DatabasePreviewReply::Refused(answer) => return Err(answer.into()),
    })
}

impl From<frt_ipc::BufferRef> for proto::BufferRef {
    fn from(buffer: frt_ipc::BufferRef) -> Self {
        Self {
            region: buffer.region,
            offset: buffer.offset,
            length: buffer.length,
        }
    }
}

impl From<proto::BufferRef> for frt_ipc::BufferRef {
    fn from(buffer: proto::BufferRef) -> Self {
        Self {
            region: buffer.region,
            offset: buffer.offset,
            length: buffer.length,
        }
    }
}

impl From<frt_ipc::ColumnDesc> for proto::ColumnDesc {
    fn from(column: frt_ipc::ColumnDesc) -> Self {
        Self {
            kind: column.kind,
            null_count: column.null_count,
            buffers: column.buffers.into_iter().map(Into::into).collect(),
            children: column.children.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<proto::ColumnDesc> for frt_ipc::ColumnDesc {
    fn from(column: proto::ColumnDesc) -> Self {
        Self {
            kind: column.kind,
            null_count: column.null_count,
            buffers: column.buffers.into_iter().map(Into::into).collect(),
            children: column.children.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<frt_ipc::BatchDesc> for proto::BatchDesc {
    fn from(batch: frt_ipc::BatchDesc) -> Self {
        Self {
            schema_id: batch.schema_id,
            rows: batch.rows,
            weights: batch.weights.map(Into::into),
            columns: batch.columns.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<proto::BatchDesc> for frt_ipc::BatchDesc {
    fn from(batch: proto::BatchDesc) -> Self {
        Self {
            schema_id: batch.schema_id,
            rows: batch.rows,
            weights: batch.weights.map(Into::into),
            columns: batch.columns.into_iter().map(Into::into).collect(),
        }
    }
}

pub(crate) const NO_ROWS: proto::BatchDesc = proto::BatchDesc {
    schema_id: 0,
    rows: 0,
    weights: None,
    columns: Vec::new(),
};

/// What a message of a stream takes from the credit of the app.
pub(crate) fn credit_of(payload: &[u8]) -> u64 {
    (HEADER_LEN + payload.len()) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The macros keep both sides complete, so one of each kind is enough here.
    #[test]
    fn everything_comes_back_from_a_message() {
        let text = || "ä".to_owned();
        let all = vec![
            Value::Null,
            Value::Bool(true),
            Value::Int32(-1),
            Value::Int64(i64::MIN),
            Value::UInt64(u64::MAX),
            Value::Float32(-0.0),
            Value::Float64(f64::NAN),
            Value::Timestamp(-5),
            Value::Text(text()),
            Value::Bytes(vec![0, 255]),
        ];
        assert_eq!(values(to_values(all.clone())), all);

        let row = RowStep {
            table: text(),
            op: Op::Update,
            key: all.clone(),
            set: vec![(text(), Value::Null)],
            add: vec![(text(), -7)],
            expect: vec![(text(), Value::Bool(false))],
        };
        let sql = BatchStep::Sql {
            statement: 3,
            params: all.clone(),
        };
        let steps = vec![BatchStep::Row(row), sql];
        let change = ChangeBatch { steps };
        assert_eq!(batch(to_steps(change.clone())), change);

        let conflicts = [
            ConflictKind::Missing { step: 1 },
            ConflictKind::Exists { step: 2 },
            ConflictKind::NotExpected {
                step: 3,
                column: text(),
            },
            ConflictKind::Taken {
                columns: vec![text()],
            },
        ];
        let conflicts = conflicts.map(|kind| {
            let rows = [Some(all.clone()), None].map(|row| CurrentRow {
                table: text(),
                key: Key(all.clone()),
                row,
            });
            Conflict {
                kind,
                rows: rows.into(),
            }
        });
        let rejects = [
            Reject::Full,
            Reject::WrongForm { step: 4 },
            Reject::TooLong {
                step: 5,
                column: text(),
            },
        ];
        let mut results = vec![
            Ok(Submitted::Committed {
                version: 9,
                change: Some(4),
            }),
            Err(Answer::Closed),
        ];
        results.extend(
            conflicts
                .clone()
                .map(|found| Ok(Submitted::Conflict(found))),
        );
        results.extend(
            rejects
                .clone()
                .map(|reject| Ok(Submitted::Rejected(reject))),
        );
        for result in results {
            assert_eq!(from_submitted(submitted(result.clone())), result);
        }
        let changed = ChangedRow {
            table: text(),
            key: Key(all.clone()),
            old: None,
            new: Some(all),
        };
        let mut results = vec![Ok(Previewed::Changes(vec![changed])), Err(Answer::Busy)];
        results.extend(conflicts.map(|found| Ok(Previewed::Conflict(found))));
        results.extend(rejects.map(|reject| Ok(Previewed::Rejected(reject))));
        for result in results {
            assert_eq!(from_previewed(previewed(result.clone())), result);
        }
    }
}
