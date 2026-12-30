//! A small app for the tests of the test library.

#![allow(dead_code)]

use frt_app::{Stage, Timestamp, command, ensure};

pub mod schema {
    frt_app::schema!("tests/app/schema.sql");
}

pub use schema::{NameId, NewName, NewNote, NewTask, SCHEMA, Tables, TaskId};

frt_app::queries! {
    #![schema = "tests/app/schema.sql"]

    live_query! {
        AllTasks(space: u64) -> OneTask { key: id, order: id }
        = "SELECT id, title, done, owner, points FROM tasks WHERE space = $space"
    }

    live_query! {
        AllNames(space: u64) -> OneName { key: person, order: person }
        = "SELECT person, name FROM names WHERE space = $space"
    }

    query! {
        Titles(space: u64) -> TitleRow
        = "SELECT title FROM tasks WHERE space = $space ORDER BY title"
    }

    query! {
        NewestNote(space: u64) -> NoteRow
        = "SELECT id FROM notes WHERE space = $space ORDER BY at DESC LIMIT 1"
    }
}

#[command]
pub fn create_task(tx: &mut Stage, id: TaskId, title: String) -> frt_app::Result {
    tx.tasks().insert(NewTask::new(id.space, id.id, title))
}

#[command]
pub fn claim_task(tx: &mut Stage, id: TaskId, me: u64) -> frt_app::Result {
    let task = tx.tasks().get(id)?;
    ensure!(task.owner().is_none(), "somebody else has it already");
    tx.tasks().update(id, |t| t.owner(Some(me)))
}

#[command]
pub fn delete_task(tx: &mut Stage, id: TaskId) -> frt_app::Result {
    tx.tasks().delete(id)
}

#[command]
pub fn take_name(tx: &mut Stage, space: u64, person: u64, name: String) -> frt_app::Result {
    tx.names().insert(NewName::new(space, person, name))
}

/// Without looking who has it.
#[command]
pub fn set_owner(tx: &mut Stage, id: TaskId, who: u64) -> frt_app::Result {
    tx.tasks().update(id, |t| t.owner(Some(who)))
}

#[command]
pub fn set_title(tx: &mut Stage, id: TaskId, title: String) -> frt_app::Result {
    tx.tasks().update(id, |t| t.title(title))
}

#[command]
pub fn set_points(tx: &mut Stage, id: TaskId, points: i64) -> frt_app::Result {
    tx.tasks().update(id, |t| t.points(points))
}

#[command]
pub fn add_points(tx: &mut Stage, id: TaskId, points: i64) -> frt_app::Result {
    tx.tasks().add(id, |t| t.points(), points)
}

#[command]
pub fn move_points(tx: &mut Stage, from: TaskId, to: TaskId, points: i64) -> frt_app::Result {
    tx.tasks().add(from, |t| t.points(), -points)?;
    tx.tasks().add(to, |t| t.points(), points)
}

#[command]
pub fn drop_name(tx: &mut Stage, space: u64, person: u64) -> frt_app::Result {
    tx.names().delete(NameId { space, person })
}

#[command]
pub fn add_note(tx: &mut Stage, space: u64, id: u64, at: Timestamp) -> frt_app::Result {
    tx.notes().insert(NewNote::new(space, id, at))
}
