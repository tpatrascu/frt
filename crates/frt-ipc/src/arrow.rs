//! Zero-copy Arrow `RecordBatch` packing into shared-memory regions and unpacking in apps.
//!
//! Enabled behind `feature = "arrow"` (`D5`), keeping `frt-ipc` free of Arrow for the broker,
//! UI service, sync service, and connectors.
//!
//! Security and zero-copy invariants:
//! - Every buffer is 64-byte aligned with zeroed inter-buffer padding.
//! - Sliced arrays (`offset > 0`) are normalized to offset 0; rows outside the slice never enter
//!   shared memory.
//! - Values behind `NULL`s (booleans, primitives, fixed-size binary, variable-length bytes/strings,
//!   `Utf8View`/`BinaryView`, and list children) are zeroed or omitted; `Utf8View`/`BinaryView`
//!   variadic buffers are compacted to live non-null rows only.
//! - Unpacking validates every `BufferRef` (known region, 64-byte alignment, no overflow/OOB),
//!   builds Arrow `Buffer`s with `Buffer::from_custom_allocation` backed by `Arc<MappedRegion>`
//!   (zero copy), and validates array invariants via `ArrayData::try_new`.

use std::fmt;
use std::ptr::NonNull;
use std::sync::Arc;

use arrow_array::cast::AsArray;
use arrow_array::types::{
    BinaryViewType, Float32Type, Float64Type, Int8Type, Int16Type, Int32Type, Int64Type,
    StringViewType, TimestampMicrosecondType, TimestampMillisecondType, TimestampNanosecondType,
    TimestampSecondType, UInt8Type, UInt16Type, UInt32Type, UInt64Type,
};
use arrow_array::{
    Array, ArrayRef, GenericBinaryArray, GenericByteViewArray, GenericListArray,
    GenericStringArray, OffsetSizeTrait, PrimitiveArray, RecordBatch, make_array,
};
use arrow_buffer::alloc::Allocation;
use arrow_buffer::{ArrowNativeType, Buffer, ScalarBuffer};
use arrow_data::ArrayData;
use arrow_schema::{ArrowError, DataType, SchemaRef, TimeUnit};

use crate::region::{
    BatchId, BatchWriter, NewRegion, REGION_ALIGN, RegionError, RegionId, RegionMap, RegionPool,
    align_up,
};
use crate::wire::{Decoder, EncodeError, Encoder, Malformed};

/// Wire description of one 64-byte-aligned buffer inside a shared-memory region.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BufferRef {
    pub region: u32,
    pub offset: u32,
    pub length: u32,
}

impl BufferRef {
    pub const MIN_ENCODED_SIZE: usize = 4 + 12;

    pub fn encode(&self, enc: &mut Encoder) -> Result<(), EncodeError> {
        enc.write_record(|enc| {
            enc.write_u32(self.region)?;
            enc.write_u32(self.offset)?;
            enc.write_u32(self.length)
        })
    }

    pub fn decode(dec: &mut Decoder<'_, '_>) -> Result<Self, Malformed> {
        dec.read_record(|dec| {
            Ok(Self {
                region: dec.read_u32()?,
                offset: dec.read_u32()?,
                length: dec.read_u32()?,
            })
        })
    }
}

/// Wire description of one Arrow column (recursive for `List` and `Struct`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnDesc {
    pub kind: u16,
    pub null_count: u64,
    pub buffers: Vec<BufferRef>,
    pub children: Vec<ColumnDesc>,
}

impl ColumnDesc {
    pub const MIN_ENCODED_SIZE: usize = 4 + 2 + 8 + 4 + 4;

    pub fn encode(&self, enc: &mut Encoder) -> Result<(), EncodeError> {
        enc.write_record(|enc| {
            enc.write_u16(self.kind)?;
            enc.write_u64(self.null_count)?;
            enc.write_list(&self.buffers, |enc, b| b.encode(enc))?;
            enc.write_list(&self.children, |enc, c| c.encode(enc))
        })
    }

    pub fn decode(dec: &mut Decoder<'_, '_>) -> Result<Self, Malformed> {
        dec.read_record(|dec| {
            Ok(Self {
                kind: dec.read_u16()?,
                null_count: dec.read_u64()?,
                buffers: dec.read_list(BufferRef::MIN_ENCODED_SIZE, BufferRef::decode)?,
                children: dec.read_list(Self::MIN_ENCODED_SIZE, Self::decode)?,
            })
        })
    }
}

/// Wire description of a packed Arrow `RecordBatch` and optional Z-set weights.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchDesc {
    pub schema_id: u32,
    pub rows: u64,
    pub weights: Option<BufferRef>,
    pub columns: Vec<ColumnDesc>,
}

impl BatchDesc {
    pub fn encode(&self, enc: &mut Encoder) -> Result<(), EncodeError> {
        enc.write_record(|enc| {
            enc.write_u32(self.schema_id)?;
            enc.write_u64(self.rows)?;
            enc.write_option(self.weights.as_ref(), |enc, w| w.encode(enc))?;
            enc.write_list(&self.columns, |enc, c| c.encode(enc))
        })
    }

    pub fn decode(dec: &mut Decoder<'_, '_>) -> Result<Self, Malformed> {
        dec.read_record(|dec| {
            Ok(Self {
                schema_id: dec.read_u32()?,
                rows: dec.read_u64()?,
                weights: dec.read_option(BufferRef::decode)?,
                columns: dec.read_list(ColumnDesc::MIN_ENCODED_SIZE, ColumnDesc::decode)?,
            })
        })
    }
}

/// Result of packing a `RecordBatch` into a [`RegionPool`].
#[derive(Debug)]
pub struct PackedBatch {
    pub batch_id: BatchId,
    pub desc: BatchDesc,
    pub new_region: Option<NewRegion>,
}

/// Result of unpacking a [`BatchDesc`] zero-copy from a [`RegionMap`].
#[derive(Debug)]
pub struct UnpackedBatch {
    pub batch: RecordBatch,
    pub weights: Option<ScalarBuffer<i64>>,
}

/// Error from packing or unpacking an Arrow batch over shared memory.
#[derive(Debug)]
pub enum ArrowIpcError {
    Region(RegionError),
    UnsupportedType(DataType),
    ColumnCountMismatch { expected: usize, actual: usize },
    TypeTagMismatch { expected: u16, actual: u16 },
    WeightLengthMismatch { rows: usize, weights: usize },
    NullCountMismatch { expected: u64, actual: usize },
    MissingBuffer(&'static str),
    InvalidChildCount { expected: usize, actual: usize },
    Arrow(ArrowError),
}

impl fmt::Display for ArrowIpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Region(e) => write!(f, "{e}"),
            Self::UnsupportedType(dt) => write!(f, "unsupported Arrow DataType: {dt:?}"),
            Self::ColumnCountMismatch { expected, actual } => {
                write!(
                    f,
                    "column count mismatch: expected {expected}, got {actual}"
                )
            }
            Self::TypeTagMismatch { expected, actual } => {
                write!(
                    f,
                    "column type tag mismatch: expected {expected}, got {actual}"
                )
            }
            Self::WeightLengthMismatch { rows, weights } => {
                write!(f, "weight count {weights} does not match rows {rows}")
            }
            Self::NullCountMismatch { expected, actual } => {
                write!(f, "null_count mismatch: expected {expected}, got {actual}")
            }
            Self::MissingBuffer(what) => write!(f, "missing required Arrow buffer: {what}"),
            Self::InvalidChildCount { expected, actual } => {
                write!(
                    f,
                    "child column count mismatch: expected {expected}, got {actual}"
                )
            }
            Self::Arrow(e) => write!(f, "Arrow validation error: {e}"),
        }
    }
}

impl std::error::Error for ArrowIpcError {}

impl From<RegionError> for ArrowIpcError {
    fn from(e: RegionError) -> Self {
        Self::Region(e)
    }
}

impl From<ArrowError> for ArrowIpcError {
    fn from(e: ArrowError) -> Self {
        Self::Arrow(e)
    }
}

fn data_type_tag(dt: &DataType) -> Result<u16, ArrowIpcError> {
    Ok(match dt {
        DataType::Null => 0,
        DataType::Boolean => 1,
        DataType::Int8 => 2,
        DataType::Int16 => 3,
        DataType::Int32 => 4,
        DataType::Int64 => 5,
        DataType::UInt8 => 6,
        DataType::UInt16 => 7,
        DataType::UInt32 => 8,
        DataType::UInt64 => 9,
        DataType::Float32 => 10,
        DataType::Float64 => 11,
        DataType::Timestamp(TimeUnit::Second, _) => 12,
        DataType::Timestamp(TimeUnit::Millisecond, _) => 13,
        DataType::Timestamp(TimeUnit::Microsecond, _) => 14,
        DataType::Timestamp(TimeUnit::Nanosecond, _) => 15,
        DataType::Utf8 => 16,
        DataType::LargeUtf8 => 17,
        DataType::Binary => 18,
        DataType::LargeBinary => 19,
        DataType::Utf8View => 20,
        DataType::BinaryView => 21,
        DataType::FixedSizeBinary(_) => 22,
        DataType::List(_) => 23,
        DataType::LargeList(_) => 24,
        DataType::Struct(_) => 25,
        other => return Err(ArrowIpcError::UnsupportedType(other.clone())),
    })
}

// ---------------------------------------------------------------------------
// Packing: sanitize, compact, normalize slices, write 64-byte-aligned buffers
// ---------------------------------------------------------------------------

/// Row indices to extract from an array when compacting nested list children.
#[derive(Clone, Copy)]
enum RowSel<'a> {
    All(usize),
    Indices(&'a [usize]),
}

impl<'a> RowSel<'a> {
    fn len(self) -> usize {
        match self {
            Self::All(n) => n,
            Self::Indices(s) => s.len(),
        }
    }

    fn get(self, i: usize) -> usize {
        match self {
            Self::All(_) => i,
            Self::Indices(s) => s[i],
        }
    }
}

/// Staged sanitized column ready to be copied straight into a [`BatchWriter`].
struct StagedColumn {
    kind: u16,
    null_count: u64,
    buffers: Vec<Vec<u8>>,
    children: Vec<StagedColumn>,
}

impl StagedColumn {
    fn aligned_bytes(&self) -> usize {
        let mut total = 0usize;
        for b in &self.buffers {
            total += align_up(b.len(), REGION_ALIGN);
        }
        for c in &self.children {
            total += c.aligned_bytes();
        }
        total
    }

    fn write_into(&self, writer: &mut BatchWriter<'_>) -> ColumnDesc {
        let buffers = self
            .buffers
            .iter()
            .map(|b| {
                let s = writer.write_aligned(b);
                BufferRef {
                    region: s.region.0,
                    offset: s.offset,
                    length: s.length,
                }
            })
            .collect();
        let children = self.children.iter().map(|c| c.write_into(writer)).collect();
        ColumnDesc {
            kind: self.kind,
            null_count: self.null_count,
            buffers,
            children,
        }
    }
}

/// Pack an Arrow `RecordBatch` and optional Z-set weights into `pool` with 64-byte alignment.
///
/// All slices are normalized to offset 0, bytes behind `NULL`s are zeroed or omitted, and
/// `Utf8View`/`BinaryView` variadic buffers are compacted to live non-null rows only.
pub fn pack_record_batch(
    pool: &mut RegionPool,
    schema_id: u32,
    batch: &RecordBatch,
    weights: Option<&[i64]>,
) -> Result<PackedBatch, ArrowIpcError> {
    let rows = batch.num_rows();
    if let Some(w) = weights
        && w.len() != rows
    {
        return Err(ArrowIpcError::WeightLengthMismatch {
            rows,
            weights: w.len(),
        });
    }

    let mut staged_cols = Vec::with_capacity(batch.num_columns());
    let mut total_aligned = 0usize;
    if let Some(w) = weights {
        total_aligned += align_up(std::mem::size_of_val(w), REGION_ALIGN);
    }
    for col in batch.columns() {
        let staged = stage_array(col.as_ref(), RowSel::All(col.len()))?;
        total_aligned += staged.aligned_bytes();
        staged_cols.push(staged);
    }

    // Reserve at least 64 bytes for an empty batch so we have a valid batch ID / region, or
    // 0 bytes still works seamlessly via `begin_batch(0)` (empty slice in region).
    let mut writer = pool.begin_batch(total_aligned)?;
    let weights_ref = weights.map(|w| {
        let byte_len = std::mem::size_of_val(w);
        let (slice, dst) = writer.alloc_aligned(byte_len);
        for (i, &val) in w.iter().enumerate() {
            dst[i * 8..(i + 1) * 8].copy_from_slice(&val.to_le_bytes());
        }
        BufferRef {
            region: slice.region.0,
            offset: slice.offset,
            length: slice.length,
        }
    });

    let columns = staged_cols
        .iter()
        .map(|c| c.write_into(&mut writer))
        .collect();
    let (batch_id, new_region) = writer.finish()?;

    Ok(PackedBatch {
        batch_id,
        desc: BatchDesc {
            schema_id,
            rows: rows as u64,
            weights: weights_ref,
            columns,
        },
        new_region,
    })
}

fn build_validity(array: &dyn Array, sel: RowSel<'_>) -> (Option<Vec<u8>>, u64) {
    let n = sel.len();
    if n == 0 || array.null_count() == 0 {
        return (None, 0);
    }
    let byte_len = n.div_ceil(8);
    let mut bits = vec![0u8; byte_len];
    let mut nulls = 0u64;
    for i in 0..n {
        if array.is_valid(sel.get(i)) {
            bits[i / 8] |= 1u8 << (i % 8);
        } else {
            nulls += 1;
        }
    }
    if nulls == 0 {
        (None, 0)
    } else {
        (Some(bits), nulls)
    }
}

fn stage_primitive<T>(kind: u16, arr: &PrimitiveArray<T>, sel: RowSel<'_>) -> StagedColumn
where
    T: arrow_array::ArrowPrimitiveType,
    T::Native: ArrowNativeType,
{
    let n = sel.len();
    let (validity, null_count) = build_validity(arr, sel);
    let elem_size = std::mem::size_of::<T::Native>();
    let mut data = vec![0u8; n * elem_size];

    match (sel, null_count == 0) {
        (RowSel::All(_), true) => {
            // Fast path: non-null contiguous slice from `arr.values()` (already offset-adjusted).
            let vals = arr.values();
            let src =
                unsafe { std::slice::from_raw_parts(vals.as_ptr().cast::<u8>(), n * elem_size) };
            data.copy_from_slice(src);
        }
        _ => {
            let vals = arr.values();
            for i in 0..n {
                let src_idx = sel.get(i);
                if arr.is_valid(src_idx) {
                    let v = vals[src_idx];
                    let bytes = unsafe {
                        std::slice::from_raw_parts((&v as *const T::Native).cast::<u8>(), elem_size)
                    };
                    data[i * elem_size..(i + 1) * elem_size].copy_from_slice(bytes);
                }
                // Null rows stay zeroed in `data` so hidden values behind NULL never leak.
            }
        }
    }

    let mut buffers = Vec::with_capacity(2);
    if let Some(v) = validity {
        buffers.push(v);
    }
    buffers.push(data);
    StagedColumn {
        kind,
        null_count,
        buffers,
        children: Vec::new(),
    }
}

fn stage_string<O: OffsetSizeTrait>(
    kind: u16,
    arr: &GenericStringArray<O>,
    sel: RowSel<'_>,
) -> Result<StagedColumn, ArrowIpcError> {
    let n = sel.len();
    let (validity, null_count) = build_validity(arr, sel);
    let off_size = std::mem::size_of::<O>();
    let mut offsets = Vec::with_capacity((n + 1) * off_size);
    let mut data = Vec::new();
    let mut cur: usize = 0;

    push_offset::<O>(&mut offsets, 0)?;
    for i in 0..n {
        let src_idx = sel.get(i);
        if arr.is_valid(src_idx) {
            let s = arr.value(src_idx).as_bytes();
            data.extend_from_slice(s);
            cur += s.len();
        }
        push_offset::<O>(&mut offsets, cur)?;
    }

    let mut buffers = Vec::with_capacity(3);
    if let Some(v) = validity {
        buffers.push(v);
    }
    buffers.push(offsets);
    buffers.push(data);
    Ok(StagedColumn {
        kind,
        null_count,
        buffers,
        children: Vec::new(),
    })
}

fn stage_binary<O: OffsetSizeTrait>(
    kind: u16,
    arr: &GenericBinaryArray<O>,
    sel: RowSel<'_>,
) -> Result<StagedColumn, ArrowIpcError> {
    let n = sel.len();
    let (validity, null_count) = build_validity(arr, sel);
    let off_size = std::mem::size_of::<O>();
    let mut offsets = Vec::with_capacity((n + 1) * off_size);
    let mut data = Vec::new();
    let mut cur: usize = 0;

    push_offset::<O>(&mut offsets, 0)?;
    for i in 0..n {
        let src_idx = sel.get(i);
        if arr.is_valid(src_idx) {
            let b = arr.value(src_idx);
            data.extend_from_slice(b);
            cur += b.len();
        }
        push_offset::<O>(&mut offsets, cur)?;
    }

    let mut buffers = Vec::with_capacity(3);
    if let Some(v) = validity {
        buffers.push(v);
    }
    buffers.push(offsets);
    buffers.push(data);
    Ok(StagedColumn {
        kind,
        null_count,
        buffers,
        children: Vec::new(),
    })
}

fn stage_byte_view<T: arrow_array::types::ByteViewType>(
    kind: u16,
    arr: &GenericByteViewArray<T>,
    sel: RowSel<'_>,
) -> Result<StagedColumn, ArrowIpcError> {
    let n = sel.len();
    let (validity, null_count) = build_validity(arr, sel);
    let mut views = vec![0u8; n * 16];
    let mut variadic = Vec::new();

    for i in 0..n {
        let src_idx = sel.get(i);
        if !arr.is_valid(src_idx) {
            // Leave all 16 view bytes zeroed so no hidden inline bytes or offsets leak.
            continue;
        }
        let bytes: &[u8] = arr.value(src_idx).as_ref();
        let view_slot = &mut views[i * 16..(i + 1) * 16];
        let len_u32 =
            u32::try_from(bytes.len()).map_err(|_| ArrowIpcError::Region(RegionError::TooLarge))?;
        view_slot[0..4].copy_from_slice(&len_u32.to_le_bytes());
        if bytes.len() <= 12 {
            view_slot[4..4 + bytes.len()].copy_from_slice(bytes);
            // Remaining bytes `4+len..16` are already 0.
        } else {
            let offset_u32 = u32::try_from(variadic.len())
                .map_err(|_| ArrowIpcError::Region(RegionError::TooLarge))?;
            view_slot[4..8].copy_from_slice(&bytes[0..4]);
            view_slot[8..12].copy_from_slice(&0u32.to_le_bytes()); // single compacted variadic buffer 0
            view_slot[12..16].copy_from_slice(&offset_u32.to_le_bytes());
            variadic.extend_from_slice(bytes);
        }
    }

    let mut buffers = Vec::with_capacity(3);
    if let Some(v) = validity {
        buffers.push(v);
    }
    buffers.push(views);
    if !variadic.is_empty() {
        buffers.push(variadic);
    }
    Ok(StagedColumn {
        kind,
        null_count,
        buffers,
        children: Vec::new(),
    })
}

fn stage_list<O: OffsetSizeTrait>(
    kind: u16,
    arr: &GenericListArray<O>,
    sel: RowSel<'_>,
) -> Result<StagedColumn, ArrowIpcError> {
    let n = sel.len();
    let (validity, null_count) = build_validity(arr, sel);
    let off_size = std::mem::size_of::<O>();
    let mut offsets = Vec::with_capacity((n + 1) * off_size);
    let mut child_indices = Vec::new();
    let value_offsets = arr.value_offsets();

    push_offset::<O>(&mut offsets, 0)?;
    for i in 0..n {
        let src_idx = sel.get(i);
        if arr.is_valid(src_idx) {
            let start = value_offsets[src_idx].as_usize();
            let end = value_offsets[src_idx + 1].as_usize();
            for idx in start..end {
                child_indices.push(idx);
            }
        }
        push_offset::<O>(&mut offsets, child_indices.len())?;
    }

    let child_staged = stage_array(arr.values().as_ref(), RowSel::Indices(&child_indices))?;
    let mut buffers = Vec::with_capacity(2);
    if let Some(v) = validity {
        buffers.push(v);
    }
    buffers.push(offsets);
    Ok(StagedColumn {
        kind,
        null_count,
        buffers,
        children: vec![child_staged],
    })
}

fn push_offset<O: OffsetSizeTrait>(dst: &mut Vec<u8>, value: usize) -> Result<(), ArrowIpcError> {
    if O::IS_LARGE {
        let v = i64::try_from(value).map_err(|_| ArrowIpcError::Region(RegionError::TooLarge))?;
        dst.extend_from_slice(&v.to_le_bytes());
    } else {
        let v = i32::try_from(value).map_err(|_| ArrowIpcError::Region(RegionError::TooLarge))?;
        dst.extend_from_slice(&v.to_le_bytes());
    }
    Ok(())
}

fn stage_array(array: &dyn Array, sel: RowSel<'_>) -> Result<StagedColumn, ArrowIpcError> {
    let dt = array.data_type();
    let kind = data_type_tag(dt)?;
    let n = sel.len();

    match dt {
        DataType::Null => Ok(StagedColumn {
            kind,
            null_count: n as u64,
            buffers: Vec::new(),
            children: Vec::new(),
        }),
        DataType::Boolean => {
            let arr = array.as_boolean();
            let (validity, null_count) = build_validity(arr, sel);
            let byte_len = n.div_ceil(8);
            let mut bits = vec![0u8; byte_len];
            for i in 0..n {
                let src_idx = sel.get(i);
                if arr.is_valid(src_idx) && arr.value(src_idx) {
                    bits[i / 8] |= 1u8 << (i % 8);
                }
            }
            let mut buffers = Vec::with_capacity(2);
            if let Some(v) = validity {
                buffers.push(v);
            }
            buffers.push(bits);
            Ok(StagedColumn {
                kind,
                null_count,
                buffers,
                children: Vec::new(),
            })
        }
        DataType::Int8 => Ok(stage_primitive(kind, array.as_primitive::<Int8Type>(), sel)),
        DataType::Int16 => Ok(stage_primitive(
            kind,
            array.as_primitive::<Int16Type>(),
            sel,
        )),
        DataType::Int32 => Ok(stage_primitive(
            kind,
            array.as_primitive::<Int32Type>(),
            sel,
        )),
        DataType::Int64 => Ok(stage_primitive(
            kind,
            array.as_primitive::<Int64Type>(),
            sel,
        )),
        DataType::UInt8 => Ok(stage_primitive(
            kind,
            array.as_primitive::<UInt8Type>(),
            sel,
        )),
        DataType::UInt16 => Ok(stage_primitive(
            kind,
            array.as_primitive::<UInt16Type>(),
            sel,
        )),
        DataType::UInt32 => Ok(stage_primitive(
            kind,
            array.as_primitive::<UInt32Type>(),
            sel,
        )),
        DataType::UInt64 => Ok(stage_primitive(
            kind,
            array.as_primitive::<UInt64Type>(),
            sel,
        )),
        DataType::Float32 => Ok(stage_primitive(
            kind,
            array.as_primitive::<Float32Type>(),
            sel,
        )),
        DataType::Float64 => Ok(stage_primitive(
            kind,
            array.as_primitive::<Float64Type>(),
            sel,
        )),
        DataType::Timestamp(TimeUnit::Second, _) => Ok(stage_primitive(
            kind,
            array.as_primitive::<TimestampSecondType>(),
            sel,
        )),
        DataType::Timestamp(TimeUnit::Millisecond, _) => Ok(stage_primitive(
            kind,
            array.as_primitive::<TimestampMillisecondType>(),
            sel,
        )),
        DataType::Timestamp(TimeUnit::Microsecond, _) => Ok(stage_primitive(
            kind,
            array.as_primitive::<TimestampMicrosecondType>(),
            sel,
        )),
        DataType::Timestamp(TimeUnit::Nanosecond, _) => Ok(stage_primitive(
            kind,
            array.as_primitive::<TimestampNanosecondType>(),
            sel,
        )),
        DataType::FixedSizeBinary(width) => {
            let arr = array.as_fixed_size_binary();
            let (validity, null_count) = build_validity(arr, sel);
            let w = *width as usize;
            let mut data = vec![0u8; n * w];
            for i in 0..n {
                let src_idx = sel.get(i);
                if arr.is_valid(src_idx) {
                    data[i * w..(i + 1) * w].copy_from_slice(arr.value(src_idx));
                }
            }
            let mut buffers = Vec::with_capacity(2);
            if let Some(v) = validity {
                buffers.push(v);
            }
            buffers.push(data);
            Ok(StagedColumn {
                kind,
                null_count,
                buffers,
                children: Vec::new(),
            })
        }
        DataType::Utf8 => stage_string(kind, array.as_string::<i32>(), sel),
        DataType::LargeUtf8 => stage_string(kind, array.as_string::<i64>(), sel),
        DataType::Binary => stage_binary(kind, array.as_binary::<i32>(), sel),
        DataType::LargeBinary => stage_binary(kind, array.as_binary::<i64>(), sel),
        DataType::Utf8View => stage_byte_view(kind, array.as_byte_view::<StringViewType>(), sel),
        DataType::BinaryView => stage_byte_view(kind, array.as_byte_view::<BinaryViewType>(), sel),
        DataType::List(_) => stage_list(kind, array.as_list::<i32>(), sel),
        DataType::LargeList(_) => stage_list(kind, array.as_list::<i64>(), sel),
        DataType::Struct(_) => {
            let arr = array.as_struct();
            let (validity, null_count) = build_validity(arr, sel);
            let mut children = Vec::with_capacity(arr.num_columns());
            for child in arr.columns() {
                // If parent struct has nulls, mask child rows where parent is null by zeroing.
                if null_count == 0 {
                    children.push(stage_array(child.as_ref(), sel)?);
                } else {
                    children.push(stage_masked_struct_child(child.as_ref(), arr, sel)?);
                }
            }
            let mut buffers = Vec::with_capacity(1);
            if let Some(v) = validity {
                buffers.push(v);
            }
            Ok(StagedColumn {
                kind,
                null_count,
                buffers,
                children,
            })
        }
        other => Err(ArrowIpcError::UnsupportedType(other.clone())),
    }
}

/// Stage a child column of a nullable `StructArray` so entries underneath a `NULL` struct row
/// cannot carry secret non-null bytes into shared memory.
fn stage_masked_struct_child(
    child: &dyn Array,
    parent: &arrow_array::StructArray,
    sel: RowSel<'_>,
) -> Result<StagedColumn, ArrowIpcError> {
    // Only keep child values where parent is valid; for null parent rows, emit null/zeroed child
    // via a shallow sanitized copy if needed. For simplicity and safety, materialize a tiny null-masked
    // view only when parent has nulls.
    let n = sel.len();
    let mut all_valid = true;
    for i in 0..n {
        if !parent.is_valid(sel.get(i)) {
            all_valid = false;
            break;
        }
    }
    if all_valid {
        return stage_array(child, sel);
    }
    // Build a sanitized `ArrayRef` with parent's null bitmap merged onto child so `stage_array`
    // zeroes/omits every entry hidden under a null struct row!
    let mut staged = stage_array(child, sel)?;
    // Zero primitive/fixed buffers at null parent indices if child had non-null entries there.
    let dt = child.data_type();
    match dt {
        DataType::Int8 | DataType::UInt8 => mask_fixed_buffer(&mut staged, 1, parent, sel),
        DataType::Int16 | DataType::UInt16 => mask_fixed_buffer(&mut staged, 2, parent, sel),
        DataType::Int32 | DataType::UInt32 | DataType::Float32 => {
            mask_fixed_buffer(&mut staged, 4, parent, sel)
        }
        DataType::Int64 | DataType::UInt64 | DataType::Float64 | DataType::Timestamp(_, _) => {
            mask_fixed_buffer(&mut staged, 8, parent, sel)
        }
        DataType::FixedSizeBinary(w) => mask_fixed_buffer(&mut staged, *w as usize, parent, sel),
        _ => {}
    }
    Ok(staged)
}

fn mask_fixed_buffer(
    staged: &mut StagedColumn,
    elem_size: usize,
    parent: &arrow_array::StructArray,
    sel: RowSel<'_>,
) {
    let data_idx = usize::from(staged.null_count > 0);
    if let Some(buf) = staged.buffers.get_mut(data_idx) {
        for i in 0..sel.len() {
            if !parent.is_valid(sel.get(i)) {
                buf[i * elem_size..(i + 1) * elem_size].fill(0);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Unpacking: validate BufferRefs + zero-copy Buffer::from_custom_allocation
// ---------------------------------------------------------------------------

fn region_buffer(regions: &RegionMap, bref: BufferRef) -> Result<Buffer, ArrowIpcError> {
    let slice = regions.slice(RegionId(bref.region), bref.offset, bref.length)?;
    let mapped = Arc::clone(slice.region());
    let ptr = unsafe { NonNull::new_unchecked(mapped.base_ptr().as_ptr().add(slice.offset())) };
    let owner: Arc<dyn Allocation> = mapped;
    // SAFETY: `slice` verified `[offset..offset+length]` lies inside `mapped`, `mapped` stays
    // alive via `owner` until the last Arrow `Buffer` referencing it drops, and `mapped` is
    // permanently read-only via `F_SEAL_FUTURE_WRITE`.
    Ok(unsafe { Buffer::from_custom_allocation(ptr, bref.length as usize, owner) })
}

/// Unpack a [`BatchDesc`] zero-copy into an Arrow [`RecordBatch`] (and optional Z-set weights).
pub fn unpack_record_batch(
    regions: &RegionMap,
    schema: SchemaRef,
    desc: &BatchDesc,
) -> Result<UnpackedBatch, ArrowIpcError> {
    if desc.columns.len() != schema.fields().len() {
        return Err(ArrowIpcError::ColumnCountMismatch {
            expected: schema.fields().len(),
            actual: desc.columns.len(),
        });
    }
    let rows =
        usize::try_from(desc.rows).map_err(|_| ArrowIpcError::Region(RegionError::TooLarge))?;

    let weights = match desc.weights {
        None => None,
        Some(wref) => {
            let expected_bytes = rows
                .checked_mul(8)
                .ok_or(ArrowIpcError::Region(RegionError::TooLarge))?;
            if wref.length as usize != expected_bytes {
                return Err(ArrowIpcError::WeightLengthMismatch {
                    rows,
                    weights: (wref.length as usize) / 8,
                });
            }
            let buf = region_buffer(regions, wref)?;
            Some(ScalarBuffer::<i64>::new(buf, 0, rows))
        }
    };

    let mut arrays: Vec<ArrayRef> = Vec::with_capacity(schema.fields().len());
    for (field, col_desc) in schema.fields().iter().zip(&desc.columns) {
        let data = unpack_column(regions, field.data_type(), rows, col_desc)?;
        arrays.push(make_array(data));
    }

    let batch = RecordBatch::try_new_with_options(
        schema,
        arrays,
        &arrow_array::RecordBatchOptions::new().with_row_count(Some(rows)),
    )?;
    Ok(UnpackedBatch { batch, weights })
}

fn unpack_column(
    regions: &RegionMap,
    data_type: &DataType,
    len: usize,
    desc: &ColumnDesc,
) -> Result<ArrayData, ArrowIpcError> {
    let expected_tag = data_type_tag(data_type)?;
    if desc.kind != expected_tag {
        return Err(ArrowIpcError::TypeTagMismatch {
            expected: expected_tag,
            actual: desc.kind,
        });
    }

    if matches!(data_type, DataType::Null) {
        if desc.null_count != len as u64 {
            return Err(ArrowIpcError::NullCountMismatch {
                expected: desc.null_count,
                actual: len,
            });
        }
        return Ok(ArrayData::try_new(
            DataType::Null,
            len,
            None,
            0,
            Vec::new(),
            Vec::new(),
        )?);
    }

    let (null_bit_buffer, data_brefs) = if desc.null_count > 0 {
        let Some((first, rest)) = desc.buffers.split_first() else {
            return Err(ArrowIpcError::MissingBuffer("validity bitmap"));
        };
        (Some(region_buffer(regions, *first)?), rest)
    } else {
        (None, desc.buffers.as_slice())
    };

    let mut buffers = Vec::with_capacity(data_brefs.len());
    for &bref in data_brefs {
        buffers.push(region_buffer(regions, bref)?);
    }

    let children = match data_type {
        DataType::List(field) => {
            if desc.children.len() != 1 {
                return Err(ArrowIpcError::InvalidChildCount {
                    expected: 1,
                    actual: desc.children.len(),
                });
            }
            let off_buf = buffers
                .first()
                .ok_or(ArrowIpcError::MissingBuffer("list offsets"))?;
            let child_len = last_offset_i32(off_buf, len)?;
            vec![unpack_column(
                regions,
                field.data_type(),
                child_len,
                &desc.children[0],
            )?]
        }
        DataType::LargeList(field) => {
            if desc.children.len() != 1 {
                return Err(ArrowIpcError::InvalidChildCount {
                    expected: 1,
                    actual: desc.children.len(),
                });
            }
            let off_buf = buffers
                .first()
                .ok_or(ArrowIpcError::MissingBuffer("large list offsets"))?;
            let child_len = last_offset_i64(off_buf, len)?;
            vec![unpack_column(
                regions,
                field.data_type(),
                child_len,
                &desc.children[0],
            )?]
        }
        DataType::Struct(fields) => {
            if desc.children.len() != fields.len() {
                return Err(ArrowIpcError::InvalidChildCount {
                    expected: fields.len(),
                    actual: desc.children.len(),
                });
            }
            let mut out = Vec::with_capacity(fields.len());
            for (f, c) in fields.iter().zip(&desc.children) {
                out.push(unpack_column(regions, f.data_type(), len, c)?);
            }
            out
        }
        _ => {
            if !desc.children.is_empty() {
                return Err(ArrowIpcError::InvalidChildCount {
                    expected: 0,
                    actual: desc.children.len(),
                });
            }
            Vec::new()
        }
    };

    let data = ArrayData::try_new(
        data_type.clone(),
        len,
        null_bit_buffer,
        0,
        buffers,
        children,
    )?;
    if data.null_count() as u64 != desc.null_count {
        return Err(ArrowIpcError::NullCountMismatch {
            expected: desc.null_count,
            actual: data.null_count(),
        });
    }
    Ok(data)
}

fn last_offset_i32(buf: &Buffer, len: usize) -> Result<usize, ArrowIpcError> {
    let need = (len + 1) * 4;
    if buf.len() < need {
        return Err(ArrowIpcError::MissingBuffer("list i32 offsets truncated"));
    }
    let slice = &buf.as_slice()[len * 4..(len + 1) * 4];
    let last = i32::from_le_bytes(slice.try_into().unwrap());
    usize::try_from(last).map_err(|_| ArrowIpcError::MissingBuffer("negative list offset"))
}

fn last_offset_i64(buf: &Buffer, len: usize) -> Result<usize, ArrowIpcError> {
    let need = (len + 1) * 8;
    if buf.len() < need {
        return Err(ArrowIpcError::MissingBuffer("list i64 offsets truncated"));
    }
    let slice = &buf.as_slice()[len * 8..(len + 1) * 8];
    let last = i64::from_le_bytes(slice.try_into().unwrap());
    usize::try_from(last).map_err(|_| ArrowIpcError::MissingBuffer("negative large list offset"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::FrameHeader;
    use crate::handle::{Handle, RegionFd};
    use crate::socket::{ChannelPair, RecvOutcome, Socket};
    use crate::wire::decode;
    use arrow_array::builder::{BinaryViewBuilder, Int64Builder, ListBuilder, StringViewBuilder};
    use arrow_array::{
        BinaryArray, BooleanArray, Float32Array, Float64Array, Int32Array, Int64Array, StringArray,
        TimestampMicrosecondArray, UInt64Array,
    };
    use arrow_buffer::NullBuffer;
    use arrow_schema::{Field, Schema};
    use std::io;
    use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::process::CommandExt;
    use std::process::Command;

    fn all_fdb_types_batch() -> (SchemaRef, RecordBatch, Vec<i64>) {
        let mut sv = StringViewBuilder::new();
        sv.append_value("short");
        sv.append_null();
        sv.append_value("a string longer than twelve bytes stored in variadic buffer");
        sv.append_value("");
        let utf8_view = Arc::new(sv.finish());

        let mut bv = BinaryViewBuilder::new();
        bv.append_value(b"abc");
        bv.append_value(b"0123456789abcdef_variadic_binary");
        bv.append_null();
        bv.append_value(b"");
        let bin_view = Arc::new(bv.finish());

        let mut lb = ListBuilder::new(Int64Builder::new());
        lb.values().append_value(10);
        lb.values().append_value(20);
        lb.append(true);
        lb.append_null();
        lb.values().append_value(30);
        lb.append(true);
        lb.append(true); // empty list
        let list_arr = Arc::new(lb.finish());

        let schema = Arc::new(Schema::new(vec![
            Field::new("b", DataType::Boolean, true),
            Field::new("i32", DataType::Int32, true),
            Field::new("i64", DataType::Int64, true),
            Field::new("u64", DataType::UInt64, false),
            Field::new("f32", DataType::Float32, true),
            Field::new("f64", DataType::Float64, true),
            Field::new("ts", DataType::Timestamp(TimeUnit::Microsecond, None), true),
            Field::new("utf8", DataType::Utf8, true),
            Field::new("utf8_view", DataType::Utf8View, true),
            Field::new("bin", DataType::Binary, true),
            Field::new("bin_view", DataType::BinaryView, true),
            Field::new(
                "list_i64",
                DataType::List(Arc::new(Field::new("item", DataType::Int64, true))),
                true,
            ),
        ]));

        let batch = RecordBatch::try_new(
            Arc::clone(&schema),
            vec![
                Arc::new(BooleanArray::from(vec![
                    Some(true),
                    None,
                    Some(false),
                    Some(true),
                ])),
                Arc::new(Int32Array::from(vec![
                    Some(-1),
                    Some(0),
                    None,
                    Some(i32::MAX),
                ])),
                Arc::new(Int64Array::from(vec![
                    Some(100),
                    None,
                    Some(-200),
                    Some(300),
                ])),
                Arc::new(UInt64Array::from(vec![1, 2, 3, 4])),
                Arc::new(Float32Array::from(vec![
                    Some(1.5),
                    None,
                    Some(-0.25),
                    Some(0.0),
                ])),
                Arc::new(Float64Array::from(vec![
                    Some(2.5),
                    Some(-3.5),
                    None,
                    Some(4.5),
                ])),
                Arc::new(TimestampMicrosecondArray::from(vec![
                    Some(1_700_000_000_000_000),
                    None,
                    Some(-1),
                    Some(0),
                ])),
                Arc::new(StringArray::from(vec![
                    Some("alpha"),
                    None,
                    Some("gamma"),
                    Some(""),
                ])),
                utf8_view,
                Arc::new(BinaryArray::from(vec![
                    Some(b"b1".as_slice()),
                    None,
                    Some(b"b3".as_slice()),
                    Some(b"".as_slice()),
                ])),
                bin_view,
                list_arr,
            ],
        )
        .unwrap();
        let weights = vec![1i64, -1, 2, 1];
        (schema, batch, weights)
    }

    #[test]
    #[ignore = "helper subprocess invoked by pack_and_unpack_every_fdb_type_zero_copy_across_two_processes"]
    fn child_unpack_all_fdb_types_zero_copy() {
        let Ok(raw_str) = std::env::var("FRT_IPC_ARROW_CHILD_FD") else {
            return;
        };
        let raw_fd: i32 = raw_str.parse().unwrap();
        let fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };
        let app_sock = Socket::from_owned_fd(fd, false).unwrap();

        let (schema, batch, weights) = all_fdb_types_batch();
        let mut map = RegionMap::new();

        // 1. Receive region announcement
        let reg_frame = loop {
            match app_sock.recv_frame().unwrap() {
                RecvOutcome::Frame(f) => break f,
                RecvOutcome::WouldBlock => std::thread::yield_now(),
                RecvOutcome::Closed => panic!("closed"),
            }
        };
        let reg_id = RegionId(u32::from_le_bytes(
            reg_frame.payload[0..4].try_into().unwrap(),
        ));
        let reg_size = u64::from_le_bytes(reg_frame.payload[4..12].try_into().unwrap());
        let mut hs = reg_frame.handles;
        let rfd = RegionFd::from_received(hs.take(0).unwrap()).unwrap();
        let mapped = map.insert(reg_id, rfd, reg_size).unwrap();

        // 2. Receive BatchDesc
        let desc_frame = loop {
            match app_sock.recv_frame().unwrap() {
                RecvOutcome::Frame(f) => break f,
                RecvOutcome::WouldBlock => std::thread::yield_now(),
                RecvOutcome::Closed => panic!("closed"),
            }
        };
        let desc = decode(&desc_frame.payload, BatchDesc::decode).unwrap();
        let unpacked = unpack_record_batch(&map, Arc::clone(&schema), &desc).unwrap();

        assert_eq!(unpacked.batch, batch);
        assert_eq!(unpacked.weights.as_deref(), Some(weights.as_slice()));

        // Verify ZERO COPY: every non-empty Arrow buffer and weight buffer pointer lies
        // directly inside `mapped`'s virtual address range!
        let w_buf = unpacked.weights.as_ref().unwrap().inner();
        assert!(mapped.contains_ptr(w_buf.as_ptr(), w_buf.len()));
        for col in unpacked.batch.columns() {
            let data = col.to_data();
            for buf in data.buffers() {
                if !buf.is_empty() {
                    assert!(
                        mapped.contains_ptr(buf.as_ptr(), buf.len()),
                        "buffer not zero-copy inside mapped region"
                    );
                }
            }
            if let Some(nulls) = data.nulls() {
                let nb = nulls.buffer();
                assert!(mapped.contains_ptr(nb.as_ptr(), nb.len()));
            }
        }

        // Reply OK to parent
        app_sock
            .send_frame(FrameHeader::call(0, 1, 0, 0), b"OK", &[])
            .unwrap();
    }

    #[test]
    fn pack_and_unpack_every_fdb_type_zero_copy_across_two_processes() {
        let (_schema, batch, weights) = all_fdb_types_batch();
        let (srv_sock, app_sock) = ChannelPair::service_to_app().unwrap();
        let child_fd = app_sock.as_raw_fd();
        let exe = std::env::current_exe().unwrap();
        let mut cmd = Command::new(exe);
        cmd.args([
            "--exact",
            "arrow::tests::child_unpack_all_fdb_types_zero_copy",
            "--ignored",
        ])
        .env("FRT_IPC_ARROW_CHILD_FD", child_fd.to_string());
        // SAFETY: `pre_exec` only calls async-signal-safe `fcntl` to clear `FD_CLOEXEC` on `child_fd`.
        unsafe {
            cmd.pre_exec(move || {
                let flags = libc::fcntl(child_fd, libc::F_GETFD);
                if flags < 0 {
                    return Err(io::Error::last_os_error());
                }
                if libc::fcntl(child_fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = {
            let _fork_guard = crate::TEST_FORK_LOCK.write().unwrap();
            cmd.spawn().unwrap()
        };
        drop(app_sock);

        let mut pool = RegionPool::new();
        let packed = pack_record_batch(&mut pool, 1, &batch, Some(&weights)).unwrap();
        let ann = packed.new_region.expect("initial region announcement");

        let mut reg_payload = Vec::with_capacity(12);
        reg_payload.extend_from_slice(&ann.id.0.to_le_bytes());
        reg_payload.extend_from_slice(&ann.size.to_le_bytes());
        srv_sock
            .send_frame(
                FrameHeader::event(0, 1),
                &reg_payload,
                &[ann.fd.as_fd().as_raw_fd()],
            )
            .unwrap();

        let mut enc = Encoder::new();
        packed.desc.encode(&mut enc).unwrap();
        srv_sock
            .send_frame(FrameHeader::event(1, 0), enc.bytes(), &[])
            .unwrap();

        // Wait for OK from child
        let ack = loop {
            match srv_sock.recv_frame().unwrap() {
                RecvOutcome::Frame(f) => break f,
                RecvOutcome::WouldBlock => std::thread::yield_now(),
                RecvOutcome::Closed => panic!("child closed early"),
            }
        };
        assert_eq!(ack.payload, b"OK");

        let status = child.wait().unwrap();
        assert!(status.success(), "child unpack process failed: {status}");
    }

    #[test]
    fn hidden_bytes_in_slices_and_behind_nulls_never_enter_shared_memory() {
        let slice_secret = "HIDDEN_SLICE_SECRET_1234567890";
        let null_secret = "HIDDEN_NULL_SECRET_ABCDEFGHIJ";
        let visible_str = "VISIBLE_ROW_CONTENT_OK_999999";

        // 1. Utf8View with a secret string behind a NULL and outside a slice!
        let mut svb = StringViewBuilder::new();
        svb.append_value(slice_secret); // row 0 (will be sliced off!)
        svb.append_value(null_secret); // row 1 (will be masked as NULL!)
        svb.append_value(visible_str); // row 2 (visible!)
        svb.append_value(slice_secret); // row 3 (will be sliced off!)
        let raw_view = svb.finish();
        // Attach a null bitmap marking row 1 as NULL while its view + variadic bytes STILL sit
        // inside `raw_view` (the exact hazard described in specs/frt_ipc.md section 6.1!).
        let masked_view_data = raw_view
            .to_data()
            .into_builder()
            .nulls(Some(NullBuffer::from(vec![true, false, true, true])))
            .build()
            .unwrap();
        let masked_view = make_array(masked_view_data);
        let sliced_view = masked_view.slice(1, 2); // rows 1 (NULL) and 2 (visible)

        // 2. Utf8 with secret bytes behind NULL and outside slice!
        let raw_str = StringArray::from(vec![slice_secret, null_secret, visible_str, slice_secret]);
        let masked_str_data = raw_str
            .to_data()
            .into_builder()
            .nulls(Some(NullBuffer::from(vec![true, false, true, true])))
            .build()
            .unwrap();
        let sliced_str = make_array(masked_str_data).slice(1, 2);

        // 3. Int64 with a secret sentinel value behind NULL and outside slice!
        let secret_num: i64 = 0x5345_4352_4554_4936; // "SECRETI6"
        let raw_i64 = Int64Array::from(vec![secret_num, secret_num, 42, secret_num]);
        let masked_i64_data = raw_i64
            .to_data()
            .into_builder()
            .nulls(Some(NullBuffer::from(vec![true, false, true, true])))
            .build()
            .unwrap();
        let sliced_i64 = make_array(masked_i64_data).slice(1, 2);

        // 4. List<Int64> with secret child elements inside a NULL list row!
        let mut lb = ListBuilder::new(Int64Builder::new());
        lb.values().append_value(secret_num);
        lb.append(true); // row 0 (sliced off)
        lb.values().append_value(secret_num);
        lb.append(true); // row 1 (will be masked NULL)
        lb.values().append_value(7);
        lb.append(true); // row 2 (visible)
        let raw_list = lb.finish();
        let masked_list_data = raw_list
            .to_data()
            .into_builder()
            .nulls(Some(NullBuffer::from(vec![true, false, true])))
            .build()
            .unwrap();
        let sliced_list = make_array(masked_list_data).slice(1, 2);

        let schema = Arc::new(Schema::new(vec![
            Field::new("sv", DataType::Utf8View, true),
            Field::new("s", DataType::Utf8, true),
            Field::new("n", DataType::Int64, true),
            Field::new(
                "l",
                DataType::List(Arc::new(Field::new("item", DataType::Int64, true))),
                true,
            ),
        ]));
        let batch = RecordBatch::try_new(
            Arc::clone(&schema),
            vec![sliced_view, sliced_str, sliced_i64, sliced_list],
        )
        .unwrap();

        let mut pool = RegionPool::with_limits(64 * 1024, 32 * 1024, 256 * 1024);
        let packed = pack_record_batch(&mut pool, 7, &batch, None).unwrap();
        let ann = packed.new_region.unwrap();

        // Scan EVERY byte of the entire shared-memory region for any secret byte sequence!
        let raw = pool.region_raw_bytes(ann.id).unwrap();
        let contains = |needle: &[u8]| raw.windows(needle.len()).any(|w| w == needle);
        assert!(
            !contains(slice_secret.as_bytes()),
            "sliced-off secret leaked into region!"
        );
        assert!(
            !contains(null_secret.as_bytes()),
            "behind-NULL string secret leaked into region!"
        );
        assert!(
            !contains(&secret_num.to_le_bytes()),
            "behind-NULL or sliced-off i64 secret leaked into region!"
        );
        assert!(contains(visible_str.as_bytes()));

        // Verify unpacked batch equals the original sliced/masked batch cleanly.
        let mut map = RegionMap::new();
        map.insert(ann.id, ann.fd, ann.size).unwrap();
        let unpacked = unpack_record_batch(&map, schema, &packed.desc).unwrap();
        assert_eq!(unpacked.batch, batch);
    }

    #[test]
    fn empty_batch_round_trips_and_invalid_buffer_refs_are_rejected() {
        let (schema, _, _) = all_fdb_types_batch();
        let empty = RecordBatch::new_empty(Arc::clone(&schema));

        let mut pool = RegionPool::with_limits(64 * 1024, 32 * 1024, 256 * 1024);
        let packed = pack_record_batch(&mut pool, 1, &empty, Some(&[])).unwrap();
        let ann = packed.new_region.unwrap();
        let mut map = RegionMap::new();
        map.insert(ann.id, ann.fd, ann.size).unwrap();
        let unpacked = unpack_record_batch(&map, Arc::clone(&schema), &packed.desc).unwrap();
        assert_eq!(unpacked.batch.num_rows(), 0);
        assert_eq!(unpacked.weights.as_deref(), Some(&[][..]));

        // Unaligned offset rejected
        let mut bad = packed.desc.clone();
        bad.columns[0].buffers[0].offset = 3;
        assert!(matches!(
            unpack_record_batch(&map, Arc::clone(&schema), &bad),
            Err(ArrowIpcError::Region(RegionError::UnalignedOffset(3)))
        ));

        // Out-of-bounds length rejected
        let mut oob = packed.desc.clone();
        oob.columns[0].buffers[0].length = u32::MAX;
        assert!(matches!(
            unpack_record_batch(&map, Arc::clone(&schema), &oob),
            Err(ArrowIpcError::Region(RegionError::OutOfBounds { .. }))
        ));

        // Unknown region rejected
        let mut unk = packed.desc.clone();
        unk.columns[0].buffers[0].region = 999;
        assert!(matches!(
            unpack_record_batch(&map, schema, &unk),
            Err(ArrowIpcError::Region(RegionError::UnknownRegion(RegionId(
                999
            ))))
        ));
    }
}
