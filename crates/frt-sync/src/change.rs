//! A change and its encoding.
//!
//! The encoding follows the rules for messages between processes: numbers have a fixed size and are
//! little-endian, and lengths come first.
//!
//! ```text
//! Change = record { steps: [Step] }
//! Step   = record { table: u16, key: [Value], op: Op,
//!                   set: [record { column: u16, value: Value }],
//!                   add: [record { column: u16, amount: i64 }],
//!                   expect: [record { column: u16, value: Value }] }
//! Op     = Insert | Update | Delete
//! Value  = Null | Bool | Int32 | Int64 | UInt64 | Float32 | Float64 | Timestamp | Text | Bytes
//!
//! record    length: u32, then the fields
//! [T]       number: u32, then the elements
//! A | B     number of the case: u16, then a record
//! text      length: u32, then the bytes. The same for bytes
//! ```
//!
//! **Each change has exactly one encoding,** because devices compare hashes of it. The decoder
//! therefore refuses every deviation, also harmless ones.

use std::fmt;

use crate::crypto::{DeviceKey, PersonKey};
use crate::schema::{ColumnNo, Schema, Table, TableNo};
use crate::tx::RowChange;
use crate::value::{Key, Row, Value};

/// Each step changes one row, so this is also the largest number of rows.
pub const MAX_STEPS: usize = 10_000;
/// The most bytes of an encoded change.
pub const MAX_CHANGE_BYTES: usize = 4_000_000;

const LENGTH: usize = 4;
const NUMBER: usize = 2;
/// The case and the length of the record behind it.
const CASE: usize = NUMBER + LENGTH;
/// A column with `NULL`, the shortest value.
const MIN_COLUMN_VALUE: usize = LENGTH + NUMBER + CASE;
const COLUMN_AMOUNT: usize = LENGTH + NUMBER + 8;
/// A step without any values: its length, table, number of key values, operation and three lists.
const MIN_STEP: usize = LENGTH + NUMBER + LENGTH + CASE + 3 * LENGTH;

/// Steps that are applied completely or not at all.
///
/// Its form was checked against a schema: tables and columns exist, and each step contains only
/// what its operation can use. Whether the values are allowed is decided when it is applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    steps: Vec<Step>,
}

/// What happens to one row. All lists are sorted by column, and none contains a key column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub table: TableNo,
    pub key: Key,
    pub op: Op,
    /// New values. Columns that an insert leaves out become `NULL`. Empty for a delete.
    pub set: Vec<(ColumnNo, Value)>,
    /// Amounts to add to whole numbers. Only for an update, and not for a column in `set`.
    pub add: Vec<(ColumnNo, i64)>,
    /// Values that the row must have before the step. Empty for an insert.
    pub expect: Vec<(ColumnNo, Value)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Insert,
    Update,
    Delete,
}

impl Op {
    fn case(self) -> u16 {
        match self {
            Op::Insert => 0,
            Op::Update => 1,
            Op::Delete => 2,
        }
    }
}

/// Why something is not a change, or not the one encoding of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Malformed {
    /// More than [`MAX_CHANGE_BYTES`].
    TooLarge,
    /// More than [`MAX_STEPS`].
    TooManySteps,
    /// A length or number says more than there is.
    Truncated,
    /// Bytes are left over behind the change or inside a record.
    BytesLeftOver,
    UnknownTable(TableNo),
    UnknownColumn(ColumnNo),
    UnknownType(u16),
    UnknownOperation(u16),
    /// A `bool` that is neither 0 nor 1.
    InvalidBool(u8),
    InvalidText,
    /// The key does not have as many values as the key of the table.
    WrongKeyLength,
    /// A stored row does not have as many values as its table has columns.
    WrongRowLength,
    /// A column appears twice or in the wrong order.
    ColumnOrder(ColumnNo),
    /// The key is given separately and cannot be changed.
    KeyColumn(ColumnNo),
    /// The same column in `set` and `add`.
    SetAndAdd(ColumnNo),
    /// `add` or `expect` in an insert, `set` or `add` in a delete.
    NotForOperation(Op),
    UnknownMessage(u16),
    /// More changes or entries than a message may have, or none.
    WrongCount(usize),
    /// Numbers of changes and entries begin with 1 and end before the largest number.
    WrongNumber(u64),
    /// A device appears twice or in the wrong order.
    DeviceOrder(DeviceKey),
    /// A payload or governance operation case that does not exist.
    UnknownCase(u16),
    /// A signature, key, or hash field had an unexpected length.
    WrongLength,
    /// Nobody may be asked to send packets there, see [`Address`](crate::contact::Address).
    ForbiddenAddress,
    /// The text of an invitation was changed or is not complete.
    WrongChecksum,
    /// A text that cannot be a [`Name`](crate::names::Name).
    WrongName,
    /// Something that cannot be a [`Server`](crate::server::Server).
    WrongServer,
    /// A person appears twice or in the wrong order.
    PersonOrder(PersonKey),
}

impl fmt::Display for Malformed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "malformed message: {self:?}")
    }
}

impl std::error::Error for Malformed {}

impl Change {
    pub fn new(schema: &Schema, steps: Vec<Step>) -> Result<Self, Malformed> {
        if steps.len() > MAX_STEPS {
            return Err(Malformed::TooManySteps);
        }
        for step in &steps {
            step.check(schema)?;
        }
        let change = Self { steps };
        if change.encoded_len() > MAX_CHANGE_BYTES {
            return Err(Malformed::TooLarge);
        }
        Ok(change)
    }

    pub fn steps(&self) -> &[Step] {
        &self.steps
    }

    pub fn encoded_len(&self) -> usize {
        LENGTH + self.content_len()
    }

    fn content_len(&self) -> usize {
        LENGTH
            + (self.steps.iter())
                .map(|step| LENGTH + step.content_len())
                .sum::<usize>()
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Writer(Vec::with_capacity(self.encoded_len()));
        out.length(self.content_len());
        out.length(self.steps.len());
        for step in &self.steps {
            step.encode(&mut out);
        }
        out.0
    }

    /// Read a change from bytes of an untrusted sender.
    ///
    /// Memory is never reserved for a number that the bytes only claim. The result takes at most
    /// six times as much memory as the bytes.
    pub fn decode(schema: &Schema, bytes: &[u8]) -> Result<Self, Malformed> {
        if bytes.len() > MAX_CHANGE_BYTES {
            return Err(Malformed::TooLarge);
        }
        let mut input = Reader(bytes);
        let change = Self::read(schema, &mut input)?;
        input.end()?;
        Ok(change)
    }

    /// The same as [`Change::decode`] for a change inside a message.
    pub(crate) fn read(schema: &Schema, input: &mut Reader) -> Result<Self, Malformed> {
        let mut content = input.record()?;
        if LENGTH + content.0.len() > MAX_CHANGE_BYTES {
            return Err(Malformed::TooLarge);
        }
        let count = content.length()?;
        if count > MAX_STEPS {
            return Err(Malformed::TooManySteps);
        }
        let steps = content.list(count, MIN_STEP, |input| Step::decode(schema, input))?;
        content.end()?;
        Ok(Self { steps })
    }
}

impl Step {
    /// Everything about the form of a step that the types do not ensure.
    fn check(&self, schema: &Schema) -> Result<(), Malformed> {
        let table = schema
            .table(self.table)
            .ok_or(Malformed::UnknownTable(self.table))?;
        if self.key.0.len() != table.key.len() {
            return Err(Malformed::WrongKeyLength);
        }
        check_columns(table, self.set.iter().map(|(column, _)| *column))?;
        check_columns(table, self.add.iter().map(|(column, _)| *column))?;
        check_columns(table, self.expect.iter().map(|(column, _)| *column))?;
        let allowed = match self.op {
            Op::Insert => self.add.is_empty() && self.expect.is_empty(),
            Op::Update => true,
            Op::Delete => self.set.is_empty() && self.add.is_empty(),
        };
        if !allowed {
            return Err(Malformed::NotForOperation(self.op));
        }
        for (column, _) in &self.add {
            if self.set.binary_search_by_key(column, |(c, _)| *c).is_ok() {
                return Err(Malformed::SetAndAdd(*column));
            }
        }
        Ok(())
    }

    fn content_len(&self) -> usize {
        let values = |values: &[(ColumnNo, Value)]| {
            LENGTH
                + (values.iter())
                    .map(|(_, value)| LENGTH + NUMBER + value.encoded_len())
                    .sum::<usize>()
        };
        NUMBER
            + LENGTH
            + self.key.0.iter().map(Value::encoded_len).sum::<usize>()
            + CASE
            + values(&self.set)
            + LENGTH
            + self.add.len() * COLUMN_AMOUNT
            + values(&self.expect)
    }

    fn encode(&self, out: &mut Writer) {
        out.length(self.content_len());
        out.number(self.table.0);
        out.length(self.key.0.len());
        for value in &self.key.0 {
            value.encode(out);
        }
        out.number(self.op.case());
        out.length(0);
        out.columns(&self.set);
        out.length(self.add.len());
        for (column, amount) in &self.add {
            out.length(COLUMN_AMOUNT - LENGTH);
            out.number(column.0);
            out.bytes(&amount.to_le_bytes());
        }
        out.columns(&self.expect);
    }

    fn decode(schema: &Schema, input: &mut Reader) -> Result<Self, Malformed> {
        let mut input = input.record()?;
        let table_no = TableNo(input.number()?);
        let table = schema
            .table(table_no)
            .ok_or(Malformed::UnknownTable(table_no))?;
        let count = input.length()?;
        if count != table.key.len() {
            return Err(Malformed::WrongKeyLength);
        }
        let key = Key(input.list(count, CASE, Value::decode)?);
        let op = match input.number()? {
            0 => Op::Insert,
            1 => Op::Update,
            2 => Op::Delete,
            case => return Err(Malformed::UnknownOperation(case)),
        };
        input.record()?.end()?;
        let set = input.columns()?;
        let count = input.length()?;
        let add = input.list(count, COLUMN_AMOUNT, |input| {
            let mut input = input.record()?;
            let column = ColumnNo(input.number()?);
            let amount = i64::from_le_bytes(input.array()?);
            input.end()?;
            Ok((column, amount))
        })?;
        let expect = input.columns()?;
        input.end()?;
        let step = Self {
            table: table_no,
            key,
            op,
            set,
            add,
            expect,
        };
        step.check(schema)?;
        Ok(step)
    }
}

fn check_columns(table: &Table, columns: impl Iterator<Item = ColumnNo>) -> Result<(), Malformed> {
    let mut last = None;
    for column in columns {
        if table.column(column).is_none() {
            return Err(Malformed::UnknownColumn(column));
        }
        if table.key.contains(&column) {
            return Err(Malformed::KeyColumn(column));
        }
        if last.is_some_and(|last| last >= column) {
            return Err(Malformed::ColumnOrder(column));
        }
        last = Some(column);
    }
    Ok(())
}

impl Value {
    fn content_len(&self) -> usize {
        match self {
            Value::Null => 0,
            Value::Bool(_) => 1,
            Value::Int32(_) | Value::Float32(_) => 4,
            Value::Int64(_) | Value::UInt64(_) | Value::Float64(_) | Value::Timestamp(_) => 8,
            Value::Text(text) => LENGTH + text.len(),
            Value::Bytes(bytes) => LENGTH + bytes.len(),
        }
    }

    fn encoded_len(&self) -> usize {
        CASE + self.content_len()
    }

    fn encode(&self, out: &mut Writer) {
        out.number(self.case());
        out.length(self.content_len());
        match self {
            Value::Null => {}
            Value::Bool(value) => out.bytes(&[u8::from(*value)]),
            Value::Int32(value) => out.bytes(&value.to_le_bytes()),
            Value::Int64(value) | Value::Timestamp(value) => out.bytes(&value.to_le_bytes()),
            Value::UInt64(value) => out.bytes(&value.to_le_bytes()),
            Value::Float32(value) => out.bytes(&value.to_bits().to_le_bytes()),
            Value::Float64(value) => out.bytes(&value.to_bits().to_le_bytes()),
            Value::Text(text) => {
                out.length(text.len());
                out.bytes(text.as_bytes());
            }
            Value::Bytes(bytes) => {
                out.length(bytes.len());
                out.bytes(bytes);
            }
        }
    }

    fn decode(input: &mut Reader) -> Result<Self, Malformed> {
        let case = input.number()?;
        let mut input = input.record()?;
        let value = match case {
            0 => Value::Null,
            1 => match input.array()? {
                [0] => Value::Bool(false),
                [1] => Value::Bool(true),
                [byte] => return Err(Malformed::InvalidBool(byte)),
            },
            2 => Value::Int32(i32::from_le_bytes(input.array()?)),
            3 => Value::Int64(i64::from_le_bytes(input.array()?)),
            4 => Value::UInt64(u64::from_le_bytes(input.array()?)),
            5 => Value::Float32(f32::from_bits(u32::from_le_bytes(input.array()?))),
            6 => Value::Float64(f64::from_bits(u64::from_le_bytes(input.array()?))),
            7 => Value::Timestamp(i64::from_le_bytes(input.array()?)),
            8 => {
                let bytes = input.record()?.0;
                let text = str::from_utf8(bytes).map_err(|_| Malformed::InvalidText)?;
                Value::Text(text.into())
            }
            9 => Value::Bytes(input.record()?.0.into()),
            case => return Err(Malformed::UnknownType(case)),
        };
        input.end()?;
        Ok(value)
    }
}

/// Encode a row for its hash, so this must never change.
///
/// ```text
/// Row = record { table: u16, values: [Value] }
/// ```
pub(crate) fn encode_row(table: TableNo, row: &Row) -> Vec<u8> {
    let len = NUMBER + LENGTH + row.iter().map(Value::encoded_len).sum::<usize>();
    let mut out = Writer(Vec::with_capacity(LENGTH + len));
    out.length(len);
    out.number(table.0);
    out.length(row.len());
    for value in row {
        value.encode(&mut out);
    }
    out.0
}

/// Encode what a change did, for the outbox. This never leaves the device.
///
/// ```text
/// Effect = [record { table: u16, old: [Value], new: [Value] }]
/// ```
///
/// A row that did not exist has no values. The key is part of the row.
pub(crate) fn encode_effect(effect: &[RowChange]) -> Vec<u8> {
    let mut out = Writer(Vec::new());
    out.length(effect.len());
    for change in effect {
        let rows = [&change.old, &change.new].map(|row| row.as_deref().unwrap_or_default());
        let values = rows.iter().copied().flatten().map(Value::encoded_len);
        out.length(NUMBER + 2 * LENGTH + values.sum::<usize>());
        out.number(change.table.0);
        for row in rows {
            out.length(row.len());
            for value in row {
                value.encode(&mut out);
            }
        }
    }
    out.0
}

/// Read what [`encode_effect`] has written. An error means that the stored bytes are damaged.
pub(crate) fn decode_effect(schema: &Schema, bytes: &[u8]) -> Result<Vec<RowChange>, Malformed> {
    let mut input = Reader(bytes);
    let count = input.length()?;
    let effect = input.list(count, 2 * LENGTH + NUMBER + LENGTH, |input| {
        let mut input = input.record()?;
        let no = TableNo(input.number()?);
        let table = schema.table(no).ok_or(Malformed::UnknownTable(no))?;
        let mut row = || -> Result<Option<Row>, Malformed> {
            let count = input.length()?;
            if count != 0 && count != table.columns.len() {
                return Err(Malformed::WrongRowLength);
            }
            let row = input.list(count, CASE, Value::decode)?;
            Ok((!row.is_empty()).then_some(row))
        };
        let (old, new) = (row()?, row()?);
        input.end()?;
        let key = (old.as_ref().or(new.as_ref()))
            .map(|row| table.key_of(row))
            .ok_or(Malformed::WrongRowLength)?;
        Ok(RowChange {
            table: no,
            key,
            old,
            new,
        })
    })?;
    input.end()?;
    Ok(effect)
}

/// Writes the parts of a message.
pub struct Writer(pub Vec<u8>);

impl Writer {
    pub fn bytes(&mut self, bytes: &[u8]) {
        self.0.extend_from_slice(bytes);
    }

    pub fn byte(&mut self, value: u8) {
        self.0.push(value);
    }

    pub fn number(&mut self, number: u16) {
        self.bytes(&number.to_le_bytes());
    }

    pub fn long(&mut self, number: u64) {
        self.bytes(&number.to_le_bytes());
    }

    /// A length in bytes or a number of elements.
    pub fn length(&mut self, length: usize) {
        let length = u32::try_from(length).expect("encoded length fits in u32");
        self.bytes(&length.to_le_bytes());
    }

    pub fn blob(&mut self, bytes: &[u8]) {
        self.length(bytes.len());
        self.bytes(bytes);
    }

    pub fn text(&mut self, text: &str) {
        self.blob(text.as_bytes());
    }

    fn columns(&mut self, columns: &[(ColumnNo, Value)]) {
        self.length(columns.len());
        for (column, value) in columns {
            self.length(NUMBER + value.encoded_len());
            self.number(column.0);
            value.encode(self);
        }
    }
}

/// The bytes that were not read yet.
pub struct Reader<'a>(pub &'a [u8]);

impl<'a> Reader<'a> {
    pub fn array<const N: usize>(&mut self) -> Result<[u8; N], Malformed> {
        let (array, rest) = self.0.split_first_chunk().ok_or(Malformed::Truncated)?;
        self.0 = rest;
        Ok(*array)
    }

    pub fn byte(&mut self) -> Result<u8, Malformed> {
        let [b] = self.array()?;
        Ok(b)
    }

    pub fn number(&mut self) -> Result<u16, Malformed> {
        Ok(u16::from_le_bytes(self.array()?))
    }

    pub fn long(&mut self) -> Result<u64, Malformed> {
        Ok(u64::from_le_bytes(self.array()?))
    }

    pub fn length(&mut self) -> Result<usize, Malformed> {
        let length = u32::from_le_bytes(self.array()?);
        usize::try_from(length).map_err(|_| Malformed::Truncated)
    }

    pub fn blob(&mut self) -> Result<&'a [u8], Malformed> {
        Ok(self.record()?.0)
    }

    pub fn text(&mut self) -> Result<&'a str, Malformed> {
        str::from_utf8(self.blob()?).map_err(|_| Malformed::InvalidText)
    }

    /// Read a length and return that many bytes behind it.
    pub fn record(&mut self) -> Result<Reader<'a>, Malformed> {
        let length = self.length()?;
        let (record, rest) = self
            .0
            .split_at_checked(length)
            .ok_or(Malformed::Truncated)?;
        self.0 = rest;
        Ok(Reader(record))
    }

    /// Read `count` elements that take at least `min_len` bytes each.
    pub fn list<T>(
        &mut self,
        count: usize,
        min_len: usize,
        mut element: impl FnMut(&mut Self) -> Result<T, Malformed>,
    ) -> Result<Vec<T>, Malformed> {
        if count > self.0.len() / min_len {
            return Err(Malformed::Truncated);
        }
        let mut list = Vec::with_capacity(count);
        for _ in 0..count {
            list.push(element(self)?);
        }
        Ok(list)
    }

    fn columns(&mut self) -> Result<Vec<(ColumnNo, Value)>, Malformed> {
        let count = self.length()?;
        self.list(count, MIN_COLUMN_VALUE, |input| {
            let mut input = input.record()?;
            let column = ColumnNo(input.number()?);
            let value = Value::decode(&mut input)?;
            input.end()?;
            Ok((column, value))
        })
    }

    pub fn end(&self) -> Result<(), Malformed> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(Malformed::BytesLeftOver)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_tables::{
        NOTE, TASKS, TITLE, VOTES, delete, insert, schema, task, task_key, text, update,
    };

    fn change(steps: Vec<Step>) -> Change {
        Change::new(&schema(), steps).unwrap()
    }

    fn malformed(steps: Vec<Step>) -> Malformed {
        Change::new(&schema(), steps).unwrap_err()
    }

    /// Replace the bytes at `at`, which must have been `old`.
    fn altered(bytes: &[u8], at: usize, old: &[u8], new: &[u8]) -> Result<Change, Malformed> {
        let mut bytes = bytes.to_vec();
        assert_eq!(&bytes[at..at + old.len()], old);
        bytes.splice(at..at + old.len(), new.iter().copied());
        Change::decode(&schema(), &bytes)
    }

    /// The encoding is stored and compared between devices, so it must not change by accident.
    #[test]
    fn the_encoding_is_as_documented() {
        let mut step = update(1, &[(TITLE, text("hi"))]);
        step.add = vec![(VOTES, -1)];
        step.expect = vec![(TITLE, Value::Null)];
        #[rustfmt::skip]
        let expected = [
            104, 0, 0, 0,                                   // length of the change
            1, 0, 0, 0,                                     // one step
            96, 0, 0, 0,                                    // length of the step
            0, 0,                                           // table
            2, 0, 0, 0,                                     // two key values
            4, 0, 8, 0, 0, 0, 7, 0, 0, 0, 0, 0, 0, 0,       // space 7
            4, 0, 8, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0,       // id 1
            1, 0, 0, 0, 0, 0,                               // update
            1, 0, 0, 0,                                     // set: one column
            14, 0, 0, 0, 2, 0,                              // length, column
            8, 0, 6, 0, 0, 0, 2, 0, 0, 0, b'h', b'i',       // text
            1, 0, 0, 0,                                     // add: one column
            10, 0, 0, 0, 3, 0,                              // length, column
            255, 255, 255, 255, 255, 255, 255, 255,         // -1
            1, 0, 0, 0,                                     // expect: one column
            8, 0, 0, 0, 2, 0,                               // length, column
            0, 0, 0, 0, 0, 0,                               // NULL
        ];
        let change = change(vec![step]);
        assert_eq!(change.encode(), expected);
        assert_eq!(change.encoded_len(), expected.len());
        assert_eq!(Change::decode(&schema(), &expected), Ok(change));
    }

    #[test]
    fn every_type_decodes_to_itself() {
        let values = [
            Value::Null,
            Value::Bool(true),
            Value::Int32(i32::MIN),
            Value::Int64(i64::MIN),
            Value::UInt64(u64::MAX),
            Value::Float32(-0.0),
            Value::Float64(f64::from_bits(0x7ff0_0000_0000_0001)),
            Value::Timestamp(-1),
            text("ä\0"),
            Value::Bytes(vec![0, 255]),
        ];
        for value in values {
            // The type does not fit the column in most cases. That is not the decoder's business.
            let change = change(vec![update(1, &[(TITLE, value)])]);
            assert_eq!(Change::decode(&schema(), &change.encode()), Ok(change));
        }
        let empty = change(vec![]);
        assert_eq!(Change::decode(&schema(), &empty.encode()), Ok(empty));
    }

    #[test]
    fn steps_must_fit_their_table_and_operation() {
        let mut step = update(1, &[]);
        step.table = TableNo(9);
        assert_eq!(malformed(vec![step]), Malformed::UnknownTable(TableNo(9)));

        let mut step = update(1, &[]);
        step.key.0.pop();
        assert_eq!(malformed(vec![step]), Malformed::WrongKeyLength);

        let unknown = ColumnNo(99);
        let step = update(1, &[(unknown, Value::Null)]);
        assert_eq!(malformed(vec![step]), Malformed::UnknownColumn(unknown));

        let key = ColumnNo(1);
        let step = update(1, &[(key, Value::UInt64(2))]);
        assert_eq!(malformed(vec![step]), Malformed::KeyColumn(key));

        for second in [TITLE, VOTES] {
            let step = update(1, &[(VOTES, Value::Null), (second, Value::Null)]);
            assert_eq!(malformed(vec![step]), Malformed::ColumnOrder(second));
        }

        let mut step = update(1, &[(VOTES, Value::Int64(1))]);
        step.add = vec![(VOTES, 1)];
        assert_eq!(malformed(vec![step]), Malformed::SetAndAdd(VOTES));

        let mut step = insert(1, "a");
        step.add = vec![(VOTES, 1)];
        assert_eq!(
            malformed(vec![step]),
            Malformed::NotForOperation(Op::Insert)
        );
        let mut step = delete(1);
        step.set = vec![(VOTES, Value::Null)];
        assert_eq!(
            malformed(vec![step]),
            Malformed::NotForOperation(Op::Delete)
        );
    }

    #[test]
    fn altered_bytes_are_refused() {
        let schema = schema();
        let bytes = change(vec![update(
            1,
            &[(TITLE, text("hi")), (VOTES, Value::Bool(true))],
        )])
        .encode();
        for len in 0..bytes.len() {
            assert!(Change::decode(&schema, &bytes[..len]).is_err());
        }
        let mut longer = bytes.clone();
        longer.push(0);
        assert_eq!(
            Change::decode(&schema, &longer),
            Err(Malformed::BytesLeftOver)
        );

        let refused = |at, old: &[u8], new: &[u8]| altered(&bytes, at, old, new).unwrap_err();
        assert_eq!(refused(12, &[0], &[9]), Malformed::UnknownTable(TableNo(9)));
        assert_eq!(refused(14, &[2], &[3]), Malformed::WrongKeyLength);
        assert_eq!(refused(46, &[1], &[3]), Malformed::UnknownOperation(3));
        assert_eq!(refused(62, &[8], &[10]), Malformed::UnknownType(10));
        assert_eq!(refused(72, b"h", &[0xff]), Malformed::InvalidText);
        assert_eq!(refused(86, &[1], &[2]), Malformed::InvalidBool(2));
        // The text ends one byte earlier, and the record around it does not.
        assert_eq!(refused(68, &[2], &[1]), Malformed::BytesLeftOver);
    }

    #[test]
    fn limits_hold_exactly() {
        let schema = schema();
        let steps = |count: u64| (0..count).map(|id| update(id, &[])).collect::<Vec<_>>();
        let largest = change(steps(10_000));
        assert_eq!(Change::decode(&schema, &largest.encode()), Ok(largest));
        assert_eq!(malformed(steps(10_001)), Malformed::TooManySteps);

        // An encoder that ignores the limit, as another device might have.
        let mut bytes = Change {
            steps: steps(10_001),
        }
        .encode();
        assert_eq!(
            Change::decode(&schema, &bytes),
            Err(Malformed::TooManySteps)
        );

        let step = |len| update(1, &[(NOTE, Value::Text("x".repeat(len)))]);
        let empty = change(vec![step(0)]).encoded_len();
        let largest = change(vec![step(MAX_CHANGE_BYTES - empty)]);
        bytes = largest.encode();
        assert_eq!(bytes.len(), MAX_CHANGE_BYTES);
        assert_eq!(Change::decode(&schema, &bytes), Ok(largest));
        let larger = vec![step(MAX_CHANGE_BYTES - empty + 1)];
        assert_eq!(malformed(larger.clone()), Malformed::TooLarge);
        bytes = Change { steps: larger }.encode();
        assert_eq!(Change::decode(&schema, &bytes), Err(Malformed::TooLarge));
    }

    #[test]
    fn an_effect_decodes_to_itself() {
        let row = |id, old: Option<&str>, new: Option<&str>| RowChange {
            table: TASKS,
            key: task_key(id),
            old: old.map(|title| task(id, title, 0)),
            new: new.map(|title| task(id, title, 0)),
        };
        let effect = [
            row(1, None, Some("a")),
            row(2, Some("b"), Some("")),
            row(3, Some("c"), None),
        ];
        let schema = schema();
        let bytes = encode_effect(&effect);
        assert_eq!(decode_effect(&schema, &bytes).unwrap(), effect);
        assert_eq!(decode_effect(&schema, &encode_effect(&[])).unwrap(), []);
        for len in 0..bytes.len() {
            assert!(decode_effect(&schema, &bytes[..len]).is_err());
        }
    }
}
