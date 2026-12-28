//! What the user can do. Each command is saved as a whole, or not at all.

use frt::{Stage, command, ensure};

use crate::schema::{NewTask, Tables, TaskId};

#[command]
pub fn create_task(tx: &mut Stage, id: TaskId, title: String) -> frt::Result {
    ensure!(!title.trim().is_empty(), "a task needs a title");
    tx.tasks().insert(NewTask::new(id.space, id.id, title))
}

#[command]
pub fn complete_task(tx: &mut Stage, id: TaskId) -> frt::Result {
    tx.tasks().update(id, |t| t.done(true))
}

/// Two people can try this at the same time. What the command reads becomes a condition, so only one
/// of them gets the task.
#[command(done_when = Confirmed)]
pub fn claim_task(tx: &mut Stage, id: TaskId, me: u64) -> frt::Result {
    let task = tx.tasks().get(id)?;
    ensure!(task.owner().is_none(), "somebody else has it already");
    tx.tasks().update(id, |t| t.owner(Some(me)))
}
