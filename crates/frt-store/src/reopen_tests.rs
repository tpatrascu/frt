//! Fail a single call, then count every later attempt to write to the same database.

use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use fdb::Error as Fdb;

use crate::answer::Answer;
use crate::app::Package;
use crate::batch::{BatchStep, ChangeBatch};
use crate::index::Index;
use crate::own::{Mutation, TestSpace};
use crate::store::{Settings, Store};
use crate::test_store::{ME, ask, open, queries, schema};
use crate::write_tests::{
    APP, HOME, OTHER, SESSION, Test, all, batch, content, done, editor, hold, patient, signalled,
    with_signal,
};

fn recovery() -> Fdb {
    Fdb::RecoveryRequired(fdb::RecoveryCause::PriorSyncFailure)
}

fn io() -> Fdb {
    Fdb::Io(std::io::Error::other("private disk error"))
}

fn unknown() -> Fdb {
    Fdb::CommitOutcomeUnknown {
        txn_id: fdb::TxnId(42),
        commit_error: Box::new(io()),
        abort_error: Box::new(io()),
    }
}

const FATAL: [fn() -> Fdb; 2] = [recovery, unknown];

fn inject(
    store: &Store,
    point: Mutation,
    nth: usize,
    failure: fn() -> Fdb,
) -> Arc<Mutex<Vec<Mutation>>> {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let record = Arc::clone(&calls);
    *store.own().mutation_hook.lock().unwrap() = Some(Arc::new(move |at| {
        let mut calls = record.lock().unwrap();
        calls.push(at);
        if at == point && calls.iter().filter(|&&p| p == point).count() == nth {
            return Err(failure());
        }
        Ok(())
    }));
    calls
}

fn stopped(test: Test, received: mpsc::Receiver<()>, calls: &Mutex<Vec<Mutation>>) {
    signalled(&received);
    let store = &test.store;
    assert!(store.needs_reopening());
    let reason = store.reopen_reason().unwrap().to_owned();
    let before = calls.lock().unwrap().clone();
    assert_eq!(
        test.app.submit(SESSION, 9, batch(vec![done(1)])).err(),
        Some(Answer::Closed)
    );
    assert_eq!(
        test.app.preview(batch(vec![done(1)])).err(),
        Some(Answer::Closed)
    );
    assert!(store.pretend_role(7, ME.person(), None).is_err());
    assert!(
        store
            .create_test_space(21, TestSpace::at(&HOME, &ME))
            .is_err()
    );
    assert!(store.own().checkpoint().is_err());
    assert!(store.own().vacuum_step("tasks", 1).is_err());
    assert_eq!(store.run_unlimited(Box::new(|_| true)), None);
    assert!(!ask(&test.app, 0, &[]).unwrap().is_empty());
    assert_eq!(*calls.lock().unwrap(), before);
    assert_eq!(store.reopen_reason(), Some(reason.as_str()));
    drop(test);
    assert_eq!(received.try_recv(), Err(mpsc::TryRecvError::Disconnected));
}

#[test]
fn a_host_failure_closes_queued_batches_previews_and_unrestricted_jobs() {
    for fail in FATAL {
        let (test, received) = with_signal(&all());
        let store = &test.store;
        let held = hold(store);
        let write = test.app.submit(SESSION, 1, batch(vec![done(1)])).unwrap();
        let preview = test.app.preview(batch(vec![done(1)])).unwrap();
        let calls = inject(store, Mutation::Rights, 1, fail);
        std::thread::scope(|scope| {
            let job = scope.spawn(|| store.run_unlimited(Box::new(|_| true)));
            wait_for(store, || store.writer().waiting() == 3);
            assert!(store.change_grant(APP, &editor()).is_err());
            drop(held);
            assert_eq!(job.join().unwrap(), None);
        });
        assert_eq!(write.wait(), Err(Answer::Closed));
        assert_eq!(preview.wait(), Err(Answer::Closed));
        assert_eq!(*calls.lock().unwrap(), [Mutation::App, Mutation::Rights]);
        stopped(test, received, &calls);
    }
}

#[test]
fn host_mutations_stop_at_the_failing_statement() {
    use Mutation::*;
    for fail in FATAL {
        for (point, nth) in [
            (App, 1),
            (Rights, 1),
            (App, 2),
            (Delete("frt_usage"), 1),
            (RequestIndex, 2),
            (ForgetIndex, 1),
            (Space, 1),
        ] {
            let (test, received) = with_signal(&all());
            let store = &test.store;
            let held = store.hold_housekeeping();
            let indexes = [
                Index::new("tasks", &["due"]),
                Index::new("tasks", &["title"]),
            ];
            if matches!(point, Rights | Delete(_)) {
                store.install(OTHER, &editor(), &[]).unwrap();
            }
            if point == ForgetIndex {
                store.own().request_indexes(APP, &indexes).unwrap();
            }
            let calls = inject(store, point, nth, fail);
            let result = match point {
                App => store.install(OTHER, &all(), &[]).map(drop),
                Rights => store.change_grant(OTHER, &all()),
                Delete(_) => store.remove(OTHER),
                RequestIndex => store.own().request_indexes(APP, &indexes),
                ForgetIndex => store.own().request_indexes(APP, &[]),
                Space => store.create_test_space(20, TestSpace::at(&HOME, &ME)),
                _ => unreachable!(),
            };
            assert!(result.is_err(), "{point:?}");
            assert_eq!(calls.lock().unwrap().last(), Some(&point));
            drop(held);
            stopped(test, received, &calls);
        }
    }
}

#[test]
fn pending_grants_must_finish_before_open_returns() {
    for fail in FATAL {
        let test = Test::new(&editor());
        inject(&test.store, Mutation::Rights, 1, fail);
        assert!(test.store.change_grant(APP, &all()).is_err());
        drop((test.app, test.store));
        let settings = Settings {
            mutation_hook: Some(Arc::new(move |at| match at {
                Mutation::App => Err(fail()),
                _ => Ok(()),
            })),
            ..patient()
        };
        let failed = Store::open_unsynced(test.dir.path(), schema(), ME.clone(), settings);
        assert!(failed.is_err());
        let store = open(test.dir.path());
        assert_eq!(store.grant_of(APP), Ok(Some(all())));
        assert!(!store.needs_reopening());
        store.open_app(APP, &[]).unwrap();
    }
}

fn trying() -> ChangeBatch {
    ChangeBatch {
        steps: vec![
            done(1).into(),
            BatchStep::Sql {
                statement: 0,
                params: vec![],
            },
        ],
    }
}

fn statements() -> Vec<crate::app::Query> {
    queries(&["UPDATE tasks SET price = price + 1 WHERE space = 7 AND done"])
}

#[test]
fn failed_temporary_writes_close_submit_and_preview_but_still_clean_up() {
    use Mutation::*;
    for fail in FATAL {
        for point in [Begin, Apply, Rollback] {
            for preview in [true, false] {
                let (test, received) = with_signal(&all());
                let store = &test.store;
                let package = Package {
                    statements: &statements(),
                    ..Package::default()
                };
                let app = store.open_app(APP, package).unwrap();
                let before = content(store);
                let calls = inject(store, point, 1, fail);
                let error = if preview {
                    app.preview(trying()).unwrap().wait().unwrap_err()
                } else {
                    app.submit(SESSION, 1, trying())
                        .unwrap()
                        .wait()
                        .unwrap_err()
                };
                assert_eq!(error, Answer::Closed);
                assert_eq!(store.reopen_reason(), Some(fail().to_string().as_str()));
                let expected = if point == Begin {
                    &[Begin][..]
                } else {
                    &[Begin, Apply, Rollback]
                };
                assert_eq!(*calls.lock().unwrap(), expected);
                assert_eq!(content(store), before);
                drop(app);
                stopped(test, received, &calls);
            }
        }
    }
}

#[test]
fn ordinary_errors_allow_another_write() {
    for fail in [
        io as fn() -> Fdb,
        || Fdb::WriteConflict {
            row_id: 1,
            holder: fdb::TxnId(2),
        },
        || Fdb::DatabaseFull {
            used: 100,
            limit: 100,
        },
        || Fdb::Cancelled,
    ] {
        let (mut test, received) = with_signal(&all());
        let store = &test.store;
        let held = store.hold_housekeeping();
        let package = Package {
            statements: &statements(),
            ..Package::default()
        };
        let app = store.open_app(APP, package).unwrap();
        for point in [Mutation::Apply, Mutation::Rollback] {
            let calls = inject(store, point, 1, fail);
            let answer = app.preview(trying()).unwrap().wait();
            assert!(!matches!(
                answer,
                Ok(crate::batch::Previewed::Changes(_)) | Err(Answer::Closed)
            ));
            assert!(calls.lock().unwrap().contains(&point));
            assert!(matches!(
                app.preview(trying()).unwrap().wait(),
                Ok(crate::batch::Previewed::Changes(_))
            ));
        }
        inject(store, Mutation::Message, 1, fail);
        assert!(store.pretend_role(7, ME.person(), None).is_err());
        inject(store, Mutation::Checkpoint, 1, fail);
        let before = store.own().log_written();
        assert!(store.own().checkpoint().is_err());
        // Probing with a second checkpoint would write a checkpoint record.
        assert_eq!(store.own().log_written(), before);
        assert!(!store.needs_reopening());
        drop(held);
        test.commit(vec![done(1)]);
        assert_eq!(received.try_recv(), Err(mpsc::TryRecvError::Empty));
    }
}

fn wait_for(store: &Store, ready: impl Fn() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{:?}",
            store.housekeeping()
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn maintenance_preserves_the_error_and_stops_before_another_step() {
    use Mutation::*;
    for fail in FATAL {
        for (point, nth) in [
            (CreateIndex, 1),
            (DropIndex, 1),
            (Vacuum, 2),
            (Checkpoint, 1),
            (Checkpoint, 2),
        ] {
            let (test, received) = with_signal(&all());
            let store = &test.store;
            let indexes = [Index::new("tasks", &["due"])];
            let request = || {
                store
                    .open_app(
                        APP,
                        Package {
                            indexes: &indexes,
                            ..Package::default()
                        },
                    )
                    .unwrap()
            };
            if point == DropIndex {
                drop(request());
                wait_for(store, || store.housekeeping().indexes_created == 1);
            }
            let held = store.hold_housekeeping();
            // The first checkpoint cannot begin a new log while somebody has written something in
            // an open transaction, so housekeeping asks the writer to try again.
            let writing = (point == Checkpoint && nth == 2).then(|| {
                store.run_unlimited(Box::new(|db| {
                    let mut txn = db.begin_owned_txn();
                    let row = vec![fdb::Value::UInt64(99), fdb::Value::UInt64(1)];
                    txn.insert(db.table_id("frt_usage").unwrap(), row).unwrap();
                    txn
                }))
            });
            let calls = inject(store, point, nth, fail);
            match point {
                CreateIndex => drop(request()),
                DropIndex => drop(store.open_app(APP, &[]).unwrap()),
                _ => store.keeper().needs_room(),
            }
            drop(held);
            wait_for(store, || store.housekeeping().last_error.is_some());
            drop(writing);
            assert_eq!(store.housekeeping().last_error, Some(fail().to_string()));
            assert_eq!(store.reopen_reason(), Some(fail().to_string().as_str()));
            let held = store.hold_housekeeping();
            {
                let attempts = calls.lock().unwrap();
                assert_eq!(attempts.iter().filter(|&&p| p == point).count(), nth);
                assert_eq!(attempts.last(), Some(&point));
            }
            store.keeper().needs_room();
            drop(held);
            stopped(test, received, &calls);
        }
    }
}

#[test]
fn a_stop_while_trying_allows_rollback_and_prevents_the_final_save() {
    use Mutation::*;
    let (test, received) = with_signal(&all());
    let store = &test.store;
    let app = store
        .open_app(
            APP,
            Package {
                statements: &statements(),
                ..Package::default()
            },
        )
        .unwrap();
    let (began, paused) = mpsc::channel();
    let (resume, next) = mpsc::channel();
    let next = Mutex::new(next);
    let calls = Arc::new(Mutex::new(Vec::new()));
    let record = Arc::clone(&calls);
    *store.own().mutation_hook.lock().unwrap() = Some(Arc::new(move |point| {
        record.lock().unwrap().push(point);
        match point {
            Apply => {
                began.send(()).unwrap();
                next.lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap();
                Ok(())
            }
            Checkpoint => Err(recovery()),
            _ => Ok(()),
        }
    }));
    let before = content(store);
    let pending = app.submit(SESSION, 1, trying()).unwrap();
    signalled(&paused);
    assert!(store.own().checkpoint().is_err());
    resume.send(()).unwrap();
    assert_eq!(pending.wait(), Err(Answer::Closed));
    assert_eq!(*calls.lock().unwrap(), [Begin, Apply, Checkpoint, Rollback]);
    assert_eq!(before, content(store));
    drop(app);
    stopped(test, received, &calls);
}

#[test]
fn a_stop_between_writes_of_one_transaction_prevents_the_next_write_and_commit() {
    use frt_sync::tx_fdb::Point;
    for space in [false, true] {
        let (test, received) = with_signal(&all());
        let store = &test.store;
        let before = content(store);
        let calls = inject(store, Mutation::Checkpoint, 1, recovery);
        let (began, paused) = mpsc::channel();
        let (resume, next) = mpsc::channel();
        let next = Mutex::new(next);
        store.set_write_hook(Some(Arc::new(move |point| {
            if matches!(point, Point::Write | Point::Commit) {
                began.send(point).unwrap();
                next.lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap();
            }
            Ok(())
        })));
        std::thread::scope(|scope| {
            let job = scope.spawn(|| {
                if space {
                    assert!(
                        store
                            .create_test_space(20, TestSpace::at(&HOME, &ME))
                            .is_err()
                    );
                } else {
                    let submitted = test.app.submit(SESSION, 1, batch(vec![done(1)])).unwrap();
                    assert_eq!(submitted.wait(), Err(Answer::Closed));
                }
            });
            assert_eq!(
                paused.recv_timeout(Duration::from_secs(10)).unwrap(),
                Point::Write
            );
            assert!(store.own().checkpoint().is_err());
            resume.send(()).unwrap();
            job.join().unwrap();
        });
        assert_eq!(paused.try_recv(), Err(mpsc::TryRecvError::Empty));
        assert_eq!(content(store), before);
        stopped(test, received, &calls);
    }
}
