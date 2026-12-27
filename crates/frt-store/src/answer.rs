//! What an app learns when a call fails.

use fdb::{Error as Fdb, EvictionReason};

/// The fixed list of errors for apps. They contain no text, so they cannot name anything hidden.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// The app has no right to do this.
    Denied,
    /// There is nothing with this name or number, or it is hidden.
    NotFound,
    /// The call itself is wrong, or computing its result failed.
    Invalid,
    /// Not now. The same call can work later.
    Busy,
    /// The rows are different from what the app expected.
    Conflict,
    TooLarge,
    Timeout,
    /// The app has lost the right that it needs.
    Revoked,
    Closed,
    /// A problem of the store or the device. The log says more.
    Internal,
}

/// Whether something that was prepared earlier can no longer be used, but perhaps still be
/// prepared again, for example after a change of the rights it depends on.
pub(crate) fn is_outdated(err: &Fdb) -> bool {
    matches!(
        err,
        Fdb::RightsChanged(_) | Fdb::StatementInvalidated(_) | Fdb::IngestTargetInvalid(_)
    )
}

/// There is no wildcard, so that a new error of fdb stops the build until somebody decides.
pub(crate) fn answer(err: &Fdb) -> Answer {
    match err {
        Fdb::AccessDenied { .. } | Fdb::StatementNotAllowed(_) => Answer::Denied,

        Fdb::TableNotFound(_)
        | Fdb::TableIdNotFound(_)
        | Fdb::IndexNotFound(_)
        | Fdb::IndexIdNotFound(_) => Answer::NotFound,

        // Its parameters do not fit, or an expression failed, such as a division by zero.
        Fdb::SqlParse(_)
        | Fdb::SqlPlan(_)
        | Fdb::SqlExec(_)
        | Fdb::Unsupported(_)
        | Fdb::TypeMismatch { .. }
        | Fdb::NotNullViolation { .. }
        | Fdb::IndexKeyTooLarge { .. }
        | Fdb::IngestRejected { .. }
        | Fdb::DuplicateRecursiveKey { .. }
        | Fdb::ViewNotIncremental(_) => Answer::Invalid,

        Fdb::IngestConflict { .. } | Fdb::UniqueViolation { .. } => Answer::Conflict,

        // The original says why the view was given up.
        Fdb::ViewEvicted { reason, .. } => match reason {
            EvictionReason::OutOfMemory { .. } => Answer::TooLarge,
            EvictionReason::TooSlow { .. } | EvictionReason::UserTooSlow { .. } => Answer::Timeout,
            EvictionReason::Failed(_) => Answer::Invalid,
            EvictionReason::Panicked(_) => Answer::Internal,
        },

        Fdb::MemoryLimitExceeded { .. }
        | Fdb::SpillLimitExceeded { .. }
        | Fdb::RecursionLimitExceeded { .. }
        | Fdb::ViewMemoryExceeded { .. } => Answer::TooLarge,

        // Only the store cancels, when the time is over.
        Fdb::Cancelled | Fdb::ViewTooSlow { .. } => Answer::Timeout,

        // Prepared again as often as allowed, or the app was removed.
        Fdb::RightsChanged(_)
        | Fdb::StatementInvalidated(_)
        | Fdb::IngestTargetInvalid(_)
        | Fdb::UserNotFound(_) => Answer::Revoked,

        Fdb::TransactionsActive(_) | Fdb::IndexBeingBuilt { .. } | Fdb::BufferPoolFull => {
            Answer::Busy
        }

        // The device, or a mistake in our code.
        Fdb::Io(_)
        | Fdb::Panicked(_)
        | Fdb::Arrow(_)
        | Fdb::Withheld
        | Fdb::DatabaseFull { .. }
        | Fdb::CorruptPage { .. }
        | Fdb::CorruptWal { .. }
        | Fdb::CdcCorrupt { .. }
        | Fdb::SpillCorrupt { .. }
        | Fdb::ViewCheckpointCorrupt { .. }
        | Fdb::UnsupportedFileFormat { .. }
        | Fdb::UnsupportedFormatVersion { .. }
        | Fdb::RecoveryRequired(_)
        | Fdb::PagePinned(_)
        | Fdb::PageFull { .. }
        | Fdb::PageVersionChainFull { .. }
        | Fdb::ScanCursorFailed
        | Fdb::InvalidConfig(_)
        | Fdb::InvalidSchema(_)
        | Fdb::TableAlreadyExists(_)
        | Fdb::IndexAlreadyExists(_)
        | Fdb::WriteConflict { .. }
        | Fdb::TxnNotActive(_)
        | Fdb::TxnNeedsAbort(_)
        | Fdb::CommitOutcomeUnknown { .. }
        | Fdb::CommittedWithDegradedCdc { .. }
        | Fdb::LateEvent { .. }
        | Fdb::ViewWithoutContents(_)
        | Fdb::ReplicatedTableReadOnly { .. } => Answer::Internal,

        // Only live queries use slots, and nothing uses streams or subscriptions.
        Fdb::CdcSlotExpired { .. }
        | Fdb::CdcSlotNotFound(_)
        | Fdb::CdcSlotAlreadyExists(_)
        | Fdb::CdcInvalidSubscription(_)
        | Fdb::CdcBootstrapPending(_)
        | Fdb::CdcStaleGeneration(_)
        | Fdb::CdcRepairRequired { .. }
        | Fdb::CdcInvalidAck { .. }
        | Fdb::CdcConsumerRaced { .. }
        | Fdb::IngestSequence { .. }
        | Fdb::IngestStreamFenced(_)
        | Fdb::IngestFrameCorrupt(_)
        | Fdb::SubscriptionNotReady(_)
        | Fdb::SubscriptionNotFound(_)
        | Fdb::SubscriptionAlreadyExists(_)
        | Fdb::SubscriptionInvalid(_) => Answer::Internal,
    }
}

/// The same for something that could be prepared before. If the store has no problem itself, the
/// app has lost the right.
pub(crate) fn answer_to_preparing_again(err: &Fdb) -> Answer {
    match answer(err) {
        Answer::Denied | Answer::NotFound | Answer::Invalid => Answer::Revoked,
        other => other,
    }
}
