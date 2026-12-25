//! After a crash at any moment, the rights in fdb are those of the saved grant.

use std::sync::{Arc, Mutex};

use fdb::Value;

use crate::app::Purpose;
use crate::errors::Result;
use crate::grant::{AppId, Grant};
use crate::own::Moment;
use crate::store::Store;
use crate::test_store::{TempDir, fill, open, reports, rows};

#[path = "../../frt-sim/src/crash_copy.rs"]
mod crash_copy;

const APP: AppId = AppId(17);
const OTHER: AppId = AppId(18);

fn rights(store: &Store) -> [Vec<Vec<Value>>; 2] {
    [
        store.own().run("SHOW USERS"),
        store.own().run("SHOW GRANTS"),
    ]
}

/// The rights of a store in which these grants were installed without a crash.
fn rights_of(app: Option<&Grant>) -> [Vec<Vec<Value>>; 2] {
    let dir = TempDir::new();
    let store = open(dir.path());
    store.install(OTHER, &reports(), &[]).unwrap();
    if let Some(grant) = app {
        store.install(APP, grant, &[]).unwrap();
    }
    rights(&store)
}

fn larger() -> Grant {
    let mut grant = reports();
    grant.spaces = None;
    grant.tables[0].delete = true;
    grant.tables.truncate(1);
    grant
}

/// Do something and keep a copy of the files at every moment.
fn copies(
    before: Option<&Grant>,
    act: impl FnOnce(&Store) -> Result<()>,
) -> Vec<(Moment, TempDir)> {
    let dir = TempDir::new();
    let store = open(dir.path());
    fill(&store);
    store.install(OTHER, &reports(), &[]).unwrap();
    if let Some(grant) = before {
        store.install(APP, grant, &[]).unwrap();
    }
    let copies = Arc::new(Mutex::new(Vec::new()));
    let (from, to) = (dir.path().to_owned(), Arc::clone(&copies));
    *store.own().hook.lock().unwrap() = Some(Box::new(move |moment| {
        let copy = TempDir::new();
        crash_copy::crash_copy(&from, copy.path());
        to.lock().unwrap().push((moment, copy));
    }));
    let _ = act(&store);
    *store.own().hook.lock().unwrap() = None;
    let copies = std::mem::take(&mut *copies.lock().unwrap());
    let moments: Vec<_> = copies.iter().map(|(moment, _)| *moment).collect();
    let all = [
        Moment::Begin,
        Moment::Announced,
        Moment::RightsChanged,
        Moment::End,
    ];
    assert_eq!(moments, all);
    copies
}

fn check(before: Option<Grant>, after: Option<Grant>, act: impl FnOnce(&Store) -> Result<()>) {
    for (moment, copy) in copies(before.as_ref(), act) {
        let expected = if moment == Moment::Begin {
            &before
        } else {
            &after
        };
        // The second time, there is nothing left to finish.
        for _ in 0..2 {
            let store = open(copy.path());
            assert_eq!(rights(&store), rights_of(expected.as_ref()), "{moment:?}");
            let states = store
                .own()
                .run("SELECT state FROM frt_apps WHERE state <> 0");
            assert!(states.is_empty(), "{moment:?}");
            // Only now, because this would also finish it.
            assert_eq!(store.grant_of(APP).unwrap(), *expected, "{moment:?}");
            if let Some(grant) = expected {
                let app = store.open_app(APP, &["SELECT * FROM tasks"]).unwrap();
                let mut session = app.session(Purpose::Reading).unwrap();
                let visible = if grant.spaces.is_some() { 1 } else { 2 };
                assert_eq!(rows(&session.query(0, &[]).unwrap()).len(), visible);
            }
        }
    }
}

#[test]
fn installing_survives_a_crash() {
    check(None, Some(reports()), |store| {
        store.install(APP, &reports(), &[]).map(|_| ())
    });
}

#[test]
fn changing_survives_a_crash() {
    check(Some(reports()), Some(larger()), |store| {
        store.change_grant(APP, &larger())
    });
}

#[test]
fn removing_survives_a_crash() {
    check(Some(reports()), None, |store| store.remove(APP));
}

/// fdb refuses the new grant again after the crash, which must not keep the store from opening.
#[test]
fn a_refused_grant_survives_a_crash() {
    let mut bad = larger();
    bad.tables[0].condition = Some("1 / price > 0".into());
    check(None, None, |store| {
        store.install(APP, &bad, &[]).map(|_| ())
    });
    let before = Some(reports());
    check(before.clone(), before, |store| {
        store.change_grant(APP, &bad)
    });
}
