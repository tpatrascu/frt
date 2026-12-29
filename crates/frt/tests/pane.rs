//! A pane with the rows of a real store, behind the same channels as in an app.

use std::sync::Arc;
use std::time::{Duration, Instant};

use frt::ui::{
    Binding, Column, CpuLayerRenderer, Element, FrameDriver, HostConfig, KeyedListConfig, Label,
};
use frt::{Action, App, ColumnMask, Cx, LiveTable, Stage, StoreError, command};
use frt_app::NoStore;
use frt_app::store_backend::StorePackage;
use frt_store::grant::{Grant, Limits, TableGrant};
use schema::*;
use stores::{LONG, Place, SPACE, TestStore};

#[path = "../../frt-app/tests/stores/mod.rs"]
mod stores;

mod schema {
    frt::schema!("tests/tasks.sql");
}

frt::queries! {
    #![schema = "tests/tasks.sql"]

    live_query! {
        OpenTasks(space: u64) -> OpenTask { key: id, order: title }
        = "SELECT id, title FROM tasks WHERE space = $space AND NOT done"
    }

    live_query! {
        Finished(space: u64) -> FinishedCount { key: () }
        = "SELECT count(*) AS tasks FROM tasks WHERE space = $space AND done"
    }
}

#[command]
fn create(tx: &mut Stage, id: TaskId, title: String) -> frt::Result {
    tx.tasks().insert(NewTask::new(id.space, id.id, title))
}

#[command]
fn finish(tx: &mut Stage, id: TaskId) -> frt::Result {
    tx.tasks().update(id, |t| t.done(true))
}

fn task_list(cx: &mut Cx) -> impl Element<Action> + use<> {
    let space = cx.space;
    let finished = cx.live(&Finished { space });
    let count = |table: &LiveTable<Finished>| {
        let count = table.at(0).map_or(0, |row| row.tasks());
        Arc::from(format!("{count} finished"))
    };
    let finished: Binding<Arc<str>> = Binding::query(finished, ColumnMask::of(0), "".into(), count);
    let size = KeyedListConfig::new(36.0, 480.0, 640.0);
    let tasks = cx.list(&OpenTasks { space }, size, |row| {
        row.label(ColumnMask::of(1), |task| task.title().into());
    });
    Column::new().child(tasks).child(Label::new(finished))
}

fn grant() -> Grant {
    let names = |names: &[&str]| names.iter().map(|&name| name.into()).collect();
    let table = TableGrant {
        table: "tasks".into(),
        read: names(&["space", "id", "title", "done"]),
        insert: names(&["space", "id", "title"]),
        update: names(&["done"]),
        delete: false,
        condition: None,
    };
    Grant {
        spaces: None,
        tables: vec![table],
        limits: Limits::default(),
    }
}

/// The titles, and how many are finished.
fn shown(driver: &FrameDriver<Action>, pane: &[frt::Live]) -> (Vec<String>, Option<i64>) {
    let id = |name: &str| pane.iter().find(|live| live.query.name == name).unwrap().id;
    let tasks = driver.table::<OpenTasks>(id("OpenTasks")).unwrap();
    let titles = tasks.rows(0..100).map(|(_, row)| row.title().to_owned());
    let finished = driver.table::<Finished>(id("Finished")).unwrap();
    (titles.collect(), finished.at(0).map(|row| row.tasks()))
}

#[test]
fn a_pane_follows_the_store_also_after_it_has_ended() {
    let store = TestStore::new(Place::with_channels(), SCHEMA.text);
    let app = store.install(1, &grant(), StorePackage::of_program(SCHEMA.id));
    let (backend, live) = app.split();
    let run = |id: u64, title: &str| {
        let (id, title) = (TaskId { space: SPACE, id }, title.to_owned());
        frt::execute(&backend, &Create { id, title }).unwrap();
    };
    run(1, "Paint");
    run(2, "Clean");

    let mut panes = App::default();
    panes.pane("tasks", task_list);
    let pane = panes.open("tasks", SPACE, 1).unwrap();
    let queries = pane.live().to_vec();
    let mut rows = pane.follow(live).unwrap();
    let config = HostConfig::new(480, 640, Vec::<Vec<u8>>::new());
    let mut driver = pane.into_driver(config, CpuLayerRenderer::new(None));
    // Draw whenever a screen would, until it shows this.
    let mut frame = 0;
    let mut until = |rows: &mut frt::PaneRows, titles: &[&str], finished: Option<i64>| {
        let start = Instant::now();
        while shown(&driver, &queries) != (titles.iter().map(|&t| t.into()).collect(), finished) {
            assert!(start.elapsed() < LONG, "{:?}", shown(&driver, &queries));
            driver.notify_changed();
            frame += 1;
            driver.on_frame(frame, frame * 16_000_000, rows).unwrap();
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    until(&mut rows, &["Clean", "Paint"], Some(0));

    let (other, _channels) = store.start(1, 2, |_| {});
    let run = |id: u64| {
        let id = TaskId { space: SPACE, id };
        frt::execute(&other.backend, &Finish { id }).unwrap();
    };
    run(2);
    until(&mut rows, &["Paint"], Some(1));
    store.kill();
    run(1);
    until(&mut rows, &[], Some(2));
    assert!(rows.take_ended().is_empty());

    // Without the right, the pane is empty and knows why.
    store.refuse([NoStore::Denied]);
    store.kill();
    until(&mut rows, &[], None);
    let ended = rows.take_ended();
    assert_eq!(ended.len(), 2);
    assert!(ended.iter().all(|(_, why)| *why == StoreError::Denied));
}
