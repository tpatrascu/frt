//! Between the messages of the store and what the library works with.

use std::sync::Arc;

use arrow_array::Int64Array;
use arrow_schema::{Field, Schema};
use fdb_query::exec::batch::ExecBatch;
use fdb_query::types::Value;
use frt_ipc::{CallError, Error, RegionMap, data_type_of, unpack_record_batch};

use crate::backend::{
    ChangeBatch, Conflict, ConflictKind, CurrentRow, Previewed, PreviewedRow, Reason, Rejected,
    RowStep, Step, StoreError, Submitted,
};
use crate::bundle::Version;
use crate::marks::Numbers;
use crate::overlay::StagedRow;
use proto::{DatabasePreviewReply, DatabaseSubmitReply};

/// From `crates/frt-store/interfaces/store.frt`.
#[allow(clippy::all, dead_code, unreachable_pub)]
pub(crate) mod proto {
    include!(concat!(env!("OUT_DIR"), "/ipc_store.rs"));
}

/// The version of both interfaces.
pub(crate) const VERSION: u16 = 1;

impl From<proto::Answer> for StoreError {
    fn from(answer: proto::Answer) -> Self {
        use proto::Answer;
        match answer {
            Answer::Denied | Answer::Revoked => Self::Denied,
            Answer::NotFound => Self::NotFound,
            Answer::Invalid | Answer::Conflict => Self::Invalid,
            Answer::Busy => Self::Busy,
            Answer::TooLarge => Self::TooLarge,
            Answer::Timeout => Self::Timeout,
            Answer::Closed => Self::Closed,
            Answer::Internal => Self::Internal,
        }
    }
}

pub(crate) fn call_error(error: CallError) -> StoreError {
    match error {
        CallError::Service(error) => match error {
            Error::Denied | Error::Revoked => StoreError::Denied,
            Error::NotFound => StoreError::NotFound,
            Error::Invalid | Error::Conflict => StoreError::Invalid,
            Error::Busy => StoreError::Busy,
            Error::TooLarge => StoreError::TooLarge,
            Error::Timeout => StoreError::Timeout,
            Error::Closed => StoreError::Closed,
            Error::Internal => StoreError::Internal,
        },
        CallError::NotSupported | CallError::Cancelled => StoreError::Internal,
    }
}

fn to_value(value: Value) -> Result<proto::Value, StoreError> {
    Ok(match value {
        Value::Null => proto::Value::Null,
        Value::Bool(value) => proto::Value::Bool(value),
        Value::Int32(value) => proto::Value::Int32(value),
        Value::Int64(value) => proto::Value::Int64(value),
        Value::UInt64(value) => proto::Value::UInt64(value),
        Value::Float32(value) => proto::Value::Float32(value),
        Value::Float64(value) => proto::Value::Float64(value),
        Value::Timestamp(value) => proto::Value::Timestamp(value),
        Value::VarChar(text) => proto::Value::Text(text),
        Value::VarBytes(bytes) => proto::Value::Bytes(bytes),
        // The macros refuse arrays.
        Value::List { .. } => return Err(StoreError::Invalid),
    })
}

fn value(value: proto::Value) -> Value {
    match value {
        proto::Value::Null => Value::Null,
        proto::Value::Bool(value) => Value::Bool(value),
        proto::Value::Int32(value) => Value::Int32(value),
        proto::Value::Int64(value) => Value::Int64(value),
        proto::Value::UInt64(value) => Value::UInt64(value),
        proto::Value::Float32(value) => Value::Float32(value),
        proto::Value::Float64(value) => Value::Float64(value),
        proto::Value::Timestamp(value) => Value::Timestamp(value),
        proto::Value::Text(text) => Value::VarChar(text),
        proto::Value::Bytes(bytes) => Value::VarBytes(bytes),
    }
}

pub(crate) fn to_values(
    values: impl IntoIterator<Item = Value>,
) -> Result<Vec<proto::Value>, StoreError> {
    values.into_iter().map(to_value).collect()
}

fn values(values: Vec<proto::Value>) -> Vec<Value> {
    values.into_iter().map(value).collect()
}

/// The number of a query or statement of this app.
pub(crate) fn number(number: Option<usize>) -> Result<u32, StoreError> {
    let number = number.and_then(|number| number.try_into().ok());
    number.ok_or(StoreError::NotFound)
}

fn row_step(step: &RowStep) -> Result<proto::RowStep, StoreError> {
    let name = |column: usize| step.table.columns[column].name.to_owned();
    let field = |(column, value): (usize, &Value)| {
        let value = to_value(value.clone())?;
        let column = name(column);
        Ok(proto::Field { column, value })
    };
    let fields = |columns: &[(usize, Value)]| {
        let columns = columns.iter().map(|(column, value)| (*column, value));
        columns.map(field).collect::<Result<Vec<_>, StoreError>>()
    };
    let (op, set, add) = match &step.change {
        StagedRow::Inserted(row) => {
            let others = row.given();
            let others = others.filter(|(column, _)| !step.table.key.contains(column));
            let set = others.map(field).collect::<Result<_, StoreError>>()?;
            (proto::Op::Insert, set, Vec::new())
        }
        StagedRow::Updated { set, add } => {
            let add = add.iter().map(|&(column, by)| proto::Amount {
                column: name(column),
                by,
            });
            (proto::Op::Update, fields(set)?, add.collect())
        }
        StagedRow::Deleted => (proto::Op::Delete, Vec::new(), Vec::new()),
    };
    Ok(proto::RowStep {
        table: step.table.name.into(),
        op,
        key: to_values(step.key.iter().cloned())?,
        set,
        add,
        expect: fields(&step.expect)?,
    })
}

pub(crate) fn steps(
    numbers: &Numbers,
    batch: &ChangeBatch,
) -> Result<Vec<proto::BatchStep>, StoreError> {
    let steps = batch.steps.iter().map(|step| {
        Ok(match step {
            Step::Row(step) => proto::BatchStep::Row(row_step(step)?),
            Step::Sql(step) => proto::BatchStep::Sql {
                statement: number(numbers.statement(step.statement))?,
                params: to_values(step.values.iter().cloned())?,
            },
        })
    });
    steps.collect()
}

fn conflict(found: proto::Conflict) -> Conflict {
    use proto::ConflictKind as Kind;
    let kind = match found.kind {
        Kind::Missing { .. } => ConflictKind::Missing,
        Kind::Exists { .. } => ConflictKind::Exists,
        Kind::NotExpected { column, .. } => ConflictKind::Changed { column },
        Kind::Taken { columns } => ConflictKind::Taken { columns },
    };
    let rows = found.rows.into_iter().map(|row| CurrentRow {
        table: row.table,
        key: values(row.key),
        row: row.row.map(values),
    });
    Conflict {
        kind,
        rows: rows.collect(),
    }
}

/// There is no wildcard, so that somebody decides about each new reason of the store.
fn rejected(reason: proto::Reject) -> Rejected {
    use proto::Reject;
    let (reason, column) = match reason {
        Reject::Denied => (Reason::Denied, None),
        Reject::UnknownTable { .. } => (Reason::Unknown, None),
        Reject::UnknownColumn { column, .. } => (Reason::Unknown, Some(column)),
        Reject::Empty
        | Reject::WrongForm { .. }
        | Reject::HiddenColumns { .. }
        | Reject::DeletesOwnRow { .. }
        | Reject::OtherSpace { .. } => (Reason::Invalid, None),
        Reject::WrongType { column, .. } => (Reason::WrongType, Some(column)),
        Reject::TooLong { column, .. } => (Reason::TooLong, Some(column)),
        Reject::NullNotAllowed { column, .. } => (Reason::NullNotAllowed, Some(column)),
        Reject::AddToNull { column, .. } | Reject::AddOverflow { column, .. } => {
            (Reason::CannotAdd, Some(column))
        }
        Reject::TooLarge => (Reason::TooLarge, None),
        Reject::Timeout => (Reason::Timeout, None),
        Reject::Full => (Reason::Full, None),
        Reject::SpaceStopped => (Reason::SpaceStopped, None),
        Reject::Forgotten => (Reason::Forgotten, None),
    };
    Rejected { reason, column }
}

pub(crate) fn submitted(reply: DatabaseSubmitReply) -> Result<Submitted, StoreError> {
    Ok(match reply {
        DatabaseSubmitReply::Committed { version, .. } => Submitted::Saved(Version(version)),
        DatabaseSubmitReply::Conflict(found) => Submitted::Conflict(conflict(found)),
        DatabaseSubmitReply::Rejected(reason) => Submitted::Rejected(rejected(reason)),
        DatabaseSubmitReply::Refused(answer) => return Err(answer.into()),
    })
}

pub(crate) fn previewed(reply: DatabasePreviewReply) -> Result<Previewed, StoreError> {
    Ok(match reply {
        DatabasePreviewReply::Changes { rows } => {
            let rows = rows.into_iter().map(|row| PreviewedRow {
                table: row.table,
                key: values(row.key),
                old: row.old.map(values),
                new: row.new.map(values),
            });
            Previewed::Changes(rows.collect())
        }
        DatabasePreviewReply::Conflict(found) => Previewed::Conflict(conflict(found)),
        DatabasePreviewReply::Rejected(reason) => Previewed::Rejected(rejected(reason)),
        DatabasePreviewReply::Refused(answer) => return Err(answer.into()),
    })
}

fn buffer(buffer: proto::BufferRef) -> frt_ipc::BufferRef {
    frt_ipc::BufferRef {
        region: buffer.region,
        offset: buffer.offset,
        length: buffer.length,
    }
}

fn column(from: proto::ColumnDesc) -> frt_ipc::ColumnDesc {
    frt_ipc::ColumnDesc {
        kind: from.kind,
        null_count: from.null_count,
        buffers: from.buffers.into_iter().map(buffer).collect(),
        children: from.children.into_iter().map(column).collect(),
    }
}

/// The rows where the store has written them. The columns have no names yet, see
/// [`Arrived::check`](crate::chunk::Arrived::check).
pub(crate) fn rows(regions: &RegionMap, desc: proto::BatchDesc) -> Result<ExecBatch, String> {
    let desc = frt_ipc::BatchDesc {
        schema_id: desc.schema_id,
        rows: desc.rows,
        weights: desc.weights.map(buffer),
        columns: desc.columns.into_iter().map(column).collect(),
    };
    let fields = desc.columns.iter().enumerate().map(|(no, column)| {
        let ty = data_type_of(column.kind).ok_or("a column has an unknown type")?;
        Ok(Field::new(format!("column_{no}"), ty, true))
    });
    let schema = Schema::new(fields.collect::<Result<Vec<_>, String>>()?);
    let found = unpack_record_batch(regions, Arc::new(schema), &desc);
    let found = found.map_err(|err| format!("a batch is damaged: {err:?}"))?;
    match found.weights {
        Some(weights) => {
            let weights = Int64Array::new(weights, None);
            ExecBatch::with_weights(found.batch, weights).map_err(|err| err.to_string())
        }
        None => Ok(ExecBatch::new(found.batch)),
    }
}
