//! Long lists, of which only the part around the screen is loaded.
//!
//! The query has a column for a range, such as the time of an event, and the store sends only rows
//! whose value is `BETWEEN` two others. This module decides which two.

use std::ops::Range;

use crate::bundle::{Bundle, BundleError, ChangeSummary};
use crate::row::Row;
use crate::table::LiveTable;

/// Rows of a query with `window:`.
pub trait WindowRow: Row {
    type Window: WindowValue;

    /// The column for the range. Rows must be sorted by it first, so it is a part of their order.
    /// It cannot be `NULL`, because no range contains that.
    fn window_of(order: &Self::OrderKey) -> Self::Window;
}

/// Values that can be the ends of a range: whole numbers and times.
pub trait WindowValue: Copy + Ord + Send + Sync + 'static {
    /// The number of the largest value, if they are counted from 0 in their order.
    const LAST: u64;

    fn number(self) -> u64;

    /// `number` is at most [`LAST`](WindowValue::LAST).
    fn from_number(number: u64) -> Self;
}

impl WindowValue for u64 {
    const LAST: u64 = u64::MAX;

    fn number(self) -> u64 {
        self
    }

    fn from_number(number: u64) -> Self {
        number
    }
}

/// Also for times, which are microseconds.
impl WindowValue for i64 {
    const LAST: u64 = u64::MAX;

    fn number(self) -> u64 {
        self.abs_diff(i64::MIN)
    }

    fn from_number(number: u64) -> Self {
        i64::MIN.wrapping_add_unsigned(number)
    }
}

impl WindowValue for i32 {
    const LAST: u64 = u32::MAX as u64;

    fn number(self) -> u64 {
        u64::from(self.abs_diff(i32::MIN))
    }

    fn from_number(number: u64) -> Self {
        i32::MIN.wrapping_add_unsigned(number as u32)
    }
}

/// `column BETWEEN low AND high`, so both ends belong to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowRange<T> {
    pub low: T,
    pub high: T,
}

impl<T: WindowValue> WindowRange<T> {
    pub fn contains(&self, value: T) -> bool {
        self.low <= value && value <= self.high
    }

    fn numbers(&self) -> (u64, u64) {
        (self.low.number(), self.high.number())
    }

    fn from_numbers(low: u64, high: u64) -> Self {
        Self {
            low: T::from_number(low),
            high: T::from_number(high.min(T::LAST)),
        }
    }
}

/// A [`LiveTable`] with the rows of a range, which follows the visible part.
///
/// The range moves in three steps:
///
/// 1. [`scroll_to`](WindowedLiveTable::scroll_to) returns a new one when the visible part comes near
///    an end.
/// 2. The app changes the parameters of the live query and
///    [applies](WindowedLiveTable::apply_bundle) what the store sends.
/// 3. It says so with [`range_loaded`](WindowedLiveTable::range_loaded). If the range had fewer rows
///    than expected, the next `scroll_to` returns a larger one.
#[derive(Debug)]
pub struct WindowedLiveTable<R: WindowRow> {
    table: LiveTable<R>,
    range: WindowRange<R::Window>,
    /// Asked for, but not loaded yet.
    next: Option<WindowRange<R::Window>>,
    /// Rows to have in reserve on both sides of the visible part.
    margin: usize,
    /// How often in a row each side was too small. The range must cross gaps of any size, so it grows
    /// twice as far each time.
    misses: [u32; 2],
    total: Option<usize>,
}

impl<R: WindowRow> WindowedLiveTable<R> {
    /// The query must start with this range.
    pub fn new(range: WindowRange<R::Window>, margin: usize) -> Self {
        Self {
            table: LiveTable::new(),
            range,
            next: None,
            margin: margin.max(1),
            misses: [0; 2],
            total: None,
        }
    }

    /// The loaded rows. All positions are counted from the first of them.
    pub fn table(&self) -> &LiveTable<R> {
        &self.table
    }

    /// To take released batches, or to prepare an update.
    pub fn table_mut(&mut self) -> &mut LiveTable<R> {
        &mut self.table
    }

    pub fn range(&self) -> WindowRange<R::Window> {
        self.range
    }

    /// How many rows the list has without the range, from a second query with `COUNT(*)`.
    pub fn total(&self) -> Option<usize> {
        self.total
    }

    /// Set it from the same version as the rows.
    pub fn set_total(&mut self, total: usize) {
        self.total = Some(total);
    }

    pub fn apply_bundle(&mut self, bundle: Bundle) -> Result<ChangeSummary<R::Key>, BundleError> {
        self.table.apply_bundle(bundle)
    }

    /// The rows of the last range are in the table, or there were none.
    pub fn range_loaded(&mut self) {
        if let Some(range) = self.next.take() {
            self.range = range;
        }
    }

    /// Tell which rows are visible. Returns the range to load if it has to change.
    pub fn scroll_to(&mut self, visible: Range<usize>) -> Option<WindowRange<R::Window>> {
        if self.next.is_some() || self.table.needs_snapshot() {
            return None;
        }
        let len = self.table.len();
        let end = visible.end.min(len);
        let start = visible.start.min(end);
        let (above, below) = (start, len - end);
        let (low, high) = self.range.numbers();
        let has_all = self.total == Some(len);
        let wants =
            |reserve: usize, at_end: bool| !has_all && !at_end && reserve < self.margin.div_ceil(2);
        let wants = [
            wants(above, low == 0),
            wants(below, high == R::Window::LAST),
        ];
        for (misses, wants) in self.misses.iter_mut().zip(wants) {
            if !wants {
                *misses = 0;
            }
        }
        let most = self.margin.saturating_mul(4);
        if wants == [false; 2] && above <= most && below <= most {
            return None;
        }
        let reach = |missing: usize, misses: u32| {
            let rows = u64::try_from(missing).unwrap_or(u64::MAX);
            let factor = 1_u64.checked_shl(misses).unwrap_or(u64::MAX);
            self.values_per_row()
                .saturating_mul(rows)
                .saturating_mul(factor)
        };
        // Leave out what is further away than the margin.
        let new_low = match above.checked_sub(self.margin) {
            Some(first) => self.number_at(first).unwrap_or(low),
            None if wants[0] => low.saturating_sub(reach(self.margin - above, self.misses[0])),
            None => low,
        };
        let new_high = match below.checked_sub(self.margin) {
            Some(_) => self.number_at(end + self.margin - 1).unwrap_or(high),
            None if wants[1] => high.saturating_add(reach(self.margin - below, self.misses[1])),
            None => high,
        };
        for (misses, wants) in self.misses.iter_mut().zip(wants) {
            *misses += u32::from(wants);
        }
        let range = WindowRange::from_numbers(new_low, new_high);
        // Many rows with the same value cannot be separated.
        if range == self.range {
            return None;
        }
        self.next = Some(range);
        Some(range)
    }

    /// Go to a place that is not loaded. Returns the range to load, also if another one is on its
    /// way.
    pub fn jump_to(&mut self, value: R::Window) -> WindowRange<R::Window> {
        let rows = u64::try_from(self.margin).unwrap_or(u64::MAX);
        let reach = self.values_per_row().saturating_mul(rows);
        let number = value.number();
        let (low, high) = (number.saturating_sub(reach), number.saturating_add(reach));
        let range = WindowRange::from_numbers(low, high);
        self.misses = [0; 2];
        self.next = Some(range);
        range
    }

    fn number_at(&self, position: usize) -> Option<u64> {
        let order = self.table.order_key_at(position)?;
        Some(R::window_of(order).number())
    }

    /// How far apart the rows are on average, at least 1.
    fn values_per_row(&self) -> u64 {
        let last = self.table.len().saturating_sub(1);
        let ends = self.number_at(0).zip(self.number_at(last));
        let between = ends.map_or(0, |(first, last)| last - first);
        if between > 0 {
            return (between / last as u64).max(1);
        }
        let (low, high) = self.range.numbers();
        // A range without an end says nothing about the distance.
        match low == 0 || high == R::Window::LAST {
            true => 1,
            false => high.saturating_sub(low).max(1),
        }
    }
}
