//! What an app learns when a call fails.

use fdb::{Error as Fdb, EvictionReason, MemoryLimitScope};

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

/// An index was dropped after fdb had looked whether the statement can still be used, and before the
/// query began to read it. Preparing it again helps too. An app only learns [`Fdb::Withheld`], so
/// ask [`UserSession::is_outdated`](crate::app::UserSession::is_outdated).
pub(crate) fn is_index_gone(err: &Fdb) -> bool {
    matches!(err, Fdb::IndexIdNotFound(_))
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
        | Fdb::UdfFailed { .. }
        | Fdb::InvalidFunction { .. }
        | Fdb::ViewNotIncremental(_) => Answer::Invalid,

        Fdb::IngestConflict { .. } | Fdb::UniqueViolation { .. } => Answer::Conflict,

        // The original says why the view was given up.
        Fdb::ViewEvicted { reason, .. } => match reason {
            EvictionReason::OutOfMemory { .. } => Answer::TooLarge,
            EvictionReason::TooSlow { .. } | EvictionReason::UserTooSlow { .. } => Answer::Timeout,
            EvictionReason::Failed(_) => Answer::Invalid,
            EvictionReason::Panicked(_) => Answer::Internal,
        },

        Fdb::MemoryLimitExceeded { scope, .. } => match scope {
            MemoryLimitScope::Global | MemoryLimitScope::GlobalViewPool => Answer::Busy,
            MemoryLimitScope::Statement
            | MemoryLimitScope::View
            | MemoryLimitScope::UserViewPool => Answer::TooLarge,
        },

        Fdb::SpillLimitExceeded { .. }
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
        // fdb handles it by filling the view again, so it should not get here.
        | Fdb::TopKNeedsRows
        // Native functions are off, or their processes cannot start. An app can change neither.
        | Fdb::ViewBlocked { .. }
        | Fdb::UdfUnavailable { .. }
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

#[test]
fn memory_refusals_depend_only_on_the_budget_that_refused() {
    use MemoryLimitScope::*;
    use fdb::exec::spill::{MemoryManager, MemoryReservation, ViewMemoryBudget};
    use fdb_query::types::UserId;
    use std::sync::Arc;

    fn refused(
        held: &mut MemoryReservation,
        bytes: usize,
        expected: MemoryLimitScope,
        result: Answer,
    ) {
        let err = held.try_grow(bytes).unwrap_err();
        assert!(
            matches!(err, Fdb::MemoryLimitExceeded { scope, .. } if scope == expected),
            "{err:?}"
        );
        assert_eq!(answer(&err), result);
    }

    let global = Arc::new(MemoryManager::new(100, 1.0));
    let statement = Arc::new(MemoryManager::child(Arc::clone(&global), 80, 1.0));
    let mut query = statement.reserve("query", None);
    let mut other = global.reserve("other", None);
    other.try_grow(50).unwrap();
    refused(&mut query, 81, Statement, Answer::TooLarge);
    refused(&mut query, 60, Global, Answer::Busy);
    drop(other);
    query.try_grow(60).unwrap();

    let budget = Arc::new(ViewMemoryBudget::new(120, 100));
    let view = |user, limit| {
        let manager = budget.memory_for_view(Some(UserId(user)), limit).unwrap();
        Arc::new(manager).reserve("view", None)
    };
    let mut first = view(1, 80);
    let mut second = view(1, 80);
    let mut hidden = view(2, 80);
    first.try_grow(60).unwrap();
    refused(&mut second, 81, View, Answer::TooLarge);
    refused(&mut second, 50, UserViewPool, Answer::TooLarge);
    hidden.try_grow(50).unwrap();
    refused(&mut second, 20, GlobalViewPool, Answer::Busy);
    drop(hidden);
    second.try_grow(20).unwrap();
}
