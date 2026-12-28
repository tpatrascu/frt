//! What can go wrong apart from the change itself.

use std::fmt;

use fdb::Error as Fdb;

use crate::crypto::DeviceKey;

/// A failure that says nothing about the change.
///
/// There is deliberately no case for "the change does not apply". That is a result, see
/// [`Outcome`](crate::apply::Outcome), and all devices agree on it. If a failure of one device
/// were recorded like that, this device would differ from all others from then on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// A problem of this device, such as a full disk. Nothing was written. Record nothing and try
    /// again later.
    Device(String),
    /// The caller has [stopped](crate::tx_fdb::FdbTx::set_stop) the transaction. Nothing was written.
    Stopped,
    /// Somebody has begun to follow a table while the transaction was already writing to it. Nothing
    /// was written, and the same can work at once.
    Raced,
    /// The database has reached its limit. Nothing was written. Cleaning it may help.
    Full(String),
    /// The change failed. Reopen the database before attempting another write.
    RecoveryRequired(String),
    /// Nobody knows whether the last transaction was written. Open the database again and look
    /// before anything else, because a second attempt could write it twice.
    Unknown(String),
    /// A mistake in our code. Nothing was written. Stop the space and report it.
    Bug(String),
    /// Two devices do not have the same history. Nothing was written. Stop the space: it can still
    /// be read, but it needs a repair.
    Stop(Stop),
}

/// How two histories contradict each other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// A device gave the same number to two changes. That happens if it returns to an older copy
    /// of its files.
    NumberUsedTwice { device: DeviceKey, number: u64 },
    /// The home has left out a change of a device.
    NumberMissing { device: DeviceKey, number: u64 },
    /// The logs are different up to this entry.
    HistoriesDiffer { number: u64 },
    /// The logs are the same up to this entry, but the rows are not. So a device has made a
    /// mistake, or its files are damaged.
    RowsDiffer { number: u64 },
}

pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Device(text) => write!(f, "problem of this device: {text}"),
            Error::Stopped => write!(f, "stopped"),
            Error::Raced => write!(f, "somebody began to follow the table meanwhile"),
            Error::Full(text) => write!(f, "no room on this device: {text}"),
            Error::RecoveryRequired(text) => write!(f, "reopen the database: {text}"),
            Error::Unknown(text) => write!(f, "unknown whether it was written: {text}"),
            Error::Bug(text) => write!(f, "mistake in the code: {text}"),
            Error::Stop(stop) => write!(f, "the histories differ: {stop:?}"),
        }
    }
}

impl std::error::Error for Error {}

/// What an error of fdb means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    Device,
    Raced,
    Full,
    RecoveryRequired,
    /// Evaluating the query of a view can report it, and that happens only while committing. Then
    /// it is a problem of this device. Anywhere else, we have passed something wrong to fdb.
    View,
    Bug,
    Unknown,
    /// The transaction was written, but the log for readers of changes is damaged until the
    /// database is opened again.
    Written,
}

/// There is no wildcard, so that a new error of fdb stops the build until somebody decides.
fn class(err: &Fdb) -> Class {
    match err {
        // The disk, damaged files, and memory.
        Fdb::Io(_)
        | Fdb::CorruptPage { .. }
        | Fdb::CorruptWal { .. }
        | Fdb::CdcCorrupt { .. }
        | Fdb::SpillCorrupt { .. }
        | Fdb::ViewCheckpointCorrupt { .. }
        | Fdb::UnsupportedFileFormat { .. }
        | Fdb::UnsupportedFormatVersion { .. }
        | Fdb::CdcRepairRequired { .. }
        | Fdb::SpillLimitExceeded { .. }
        | Fdb::MemoryLimitExceeded { .. }
        | Fdb::BufferPoolFull
        | Fdb::PagePinned(_)
        | Fdb::PageFull { .. }
        | Fdb::PageVersionChainFull { .. }
        | Fdb::ScanCursorFailed => Class::Device,

        Fdb::DatabaseFull { .. } => Class::Full,
        Fdb::RecoveryRequired(_) => Class::RecoveryRequired,

        // Something else happened to the database at the same time.
        Fdb::CdcConsumerRaced { .. } => Class::Raced,
        Fdb::WriteConflict { .. }
        | Fdb::TransactionsActive(_)
        | Fdb::IndexBeingBuilt { .. }
        | Fdb::IngestTargetInvalid(_)
        | Fdb::StatementInvalidated(_)
        | Fdb::Cancelled => Class::Device,

        // The views of apps.
        Fdb::ViewMemoryExceeded { .. } | Fdb::ViewTooSlow { .. } | Fdb::ViewEvicted { .. } => {
            Class::Device
        }
        Fdb::Arrow(_)
        | Fdb::Panicked(_)
        | Fdb::InvalidConfig(_)
        | Fdb::InvalidSchema(_)
        | Fdb::TypeMismatch { .. }
        | Fdb::NotNullViolation { .. }
        | Fdb::IndexKeyTooLarge { .. }
        | Fdb::Unsupported(_)
        | Fdb::SqlParse(_)
        | Fdb::SqlPlan(_)
        | Fdb::SqlExec(_)
        | Fdb::DuplicateRecursiveKey { .. }
        | Fdb::RecursionLimitExceeded { .. }
        | Fdb::ViewNotIncremental(_)
        // fdb handles it by filling the view again, so it should not get here.
        | Fdb::TopKNeedsRows
        | Fdb::UdfFailed { .. }
        | Fdb::InvalidFunction { .. }
        | Fdb::UdfUnavailable { .. }
        | Fdb::LateEvent { .. } => Class::View,

        // We have checked the change and the rows before.
        Fdb::IngestConflict { .. }
        | Fdb::IngestRejected { .. }
        | Fdb::UniqueViolation { .. }
        | Fdb::TxnNotActive(_)
        | Fdb::TxnNeedsAbort(_) => Class::Bug,

        // Our tables and indexes are gone, or a subscription owns them.
        Fdb::TableNotFound(_)
        | Fdb::TableIdNotFound(_)
        | Fdb::TableAlreadyExists(_)
        | Fdb::IndexNotFound(_)
        | Fdb::IndexIdNotFound(_)
        | Fdb::IndexAlreadyExists(_)
        | Fdb::ReplicatedTableReadOnly { .. } => Class::Bug,

        // Nothing here reads a view.
        Fdb::ViewWithoutContents(_) => Class::Bug,

        // Only stored views with native functions can be blocked, and nothing here creates those.
        Fdb::ViewBlocked { .. } => Class::Bug,

        // The store works without a user.
        Fdb::UserNotFound(_)
        | Fdb::AccessDenied { .. }
        | Fdb::StatementNotAllowed(_)
        | Fdb::RightsChanged(_)
        | Fdb::Withheld => Class::Bug,

        // Nothing here uses slots, streams or subscriptions.
        Fdb::CdcSlotExpired { .. }
        | Fdb::CdcSlotNotFound(_)
        | Fdb::CdcSlotAlreadyExists(_)
        | Fdb::CdcInvalidSubscription(_)
        | Fdb::CdcBootstrapPending(_)
        | Fdb::CdcStaleGeneration(_)
        | Fdb::CdcInvalidAck { .. }
        | Fdb::IngestSequence { .. }
        | Fdb::IngestStreamFenced(_)
        | Fdb::IngestFrameCorrupt(_)
        | Fdb::SubscriptionNotReady(_)
        | Fdb::SubscriptionNotFound(_)
        | Fdb::SubscriptionAlreadyExists(_)
        | Fdb::SubscriptionInvalid(_) => Class::Bug,

        Fdb::CommitOutcomeUnknown { .. } => Class::Unknown,
        Fdb::CommittedWithDegradedCdc { .. } => Class::Written,
    }
}

/// For every call except committing.
impl From<Fdb> for Error {
    fn from(err: Fdb) -> Self {
        let text = err.to_string();
        match class(&err) {
            Class::Device => Error::Device(text),
            Class::Raced => Error::Raced,
            Class::Full => Error::Full(text),
            Class::RecoveryRequired => Error::RecoveryRequired(text),
            Class::Unknown => Error::Unknown(text),
            Class::View | Class::Bug | Class::Written => Error::Bug(text),
        }
    }
}

/// What the result of a commit means.
///
/// Returns the version of the database with it. If only the log for readers of changes is damaged,
/// the transaction counts as written.
/// [`Database::cdc_degradation`](fdb::Database::cdc_degradation) tells that the database has to be
/// opened again.
pub(crate) fn committed(result: fdb::Result<u64>) -> Result<u64> {
    let err = match result {
        Ok(version) => return Ok(version),
        Err(Fdb::CommittedWithDegradedCdc { commit_ts, .. }) => return Ok(commit_ts),
        Err(err) => err,
    };
    let text = err.to_string();
    match class(&err) {
        Class::Device | Class::View => Err(Error::Device(text)),
        Class::Raced => Err(Error::Raced),
        Class::Full => Err(Error::Full(text)),
        Class::RecoveryRequired => Err(Error::RecoveryRequired(text)),
        Class::Unknown => Err(Error::Unknown(text)),
        Class::Bug | Class::Written => Err(Error::Bug(text)),
    }
}

#[cfg(test)]
mod tests {
    use fdb::TxnId;

    use super::*;

    #[test]
    fn recovery_is_distinct_from_an_ordinary_device_failure() {
        let recovery = || Fdb::RecoveryRequired(fdb::RecoveryCause::PriorSyncFailure);
        let expected = Error::RecoveryRequired(recovery().to_string());
        assert_eq!(Error::from(recovery()), expected);
        assert_eq!(committed(Err(recovery())), Err(expected));

        for error in [
            || Fdb::Io(std::io::Error::other("full disk")),
            || Fdb::WriteConflict {
                row_id: 3,
                holder: TxnId(4),
            },
            || Fdb::Cancelled,
        ] {
            assert!(matches!(Error::from(error()), Error::Device(_)));
            assert!(matches!(committed(Err(error())), Err(Error::Device(_))));
        }
        let full = || Fdb::DatabaseFull {
            used: 100,
            limit: 100,
        };
        assert!(matches!(Error::from(full()), Error::Full(_)));
        assert!(matches!(committed(Err(full())), Err(Error::Full(_))));
    }

    #[test]
    fn a_failing_view_is_a_problem_of_the_device_only_while_committing() {
        for err in [
            || Fdb::SqlExec("division by zero".into()),
            || Fdb::Panicked("panic in a view".into()),
        ] {
            assert!(matches!(committed(Err(err())), Err(Error::Device(_))));
            assert!(matches!(Error::from(err()), Error::Bug(_)));
        }
    }

    /// Trying again would write the change twice.
    #[test]
    fn a_commit_that_may_have_succeeded_is_not_a_failure() {
        let full = || Box::new(Fdb::Io(std::io::Error::other("full")));
        let written = Fdb::CommittedWithDegradedCdc {
            txn_id: TxnId(1),
            commit_ts: 5,
            source: full(),
        };
        assert_eq!(committed(Err(written)), Ok(5));
        let unknown = Fdb::CommitOutcomeUnknown {
            txn_id: TxnId(1),
            commit_error: full(),
            abort_error: full(),
        };
        assert!(matches!(committed(Err(unknown)), Err(Error::Unknown(_))));
    }

    #[test]
    fn a_race_can_be_repeated() {
        let raced = || Fdb::CdcConsumerRaced { txn: TxnId(4) };
        assert_eq!(Error::from(raced()), Error::Raced);
        assert_eq!(committed(Err(raced())), Err(Error::Raced));
    }
}
