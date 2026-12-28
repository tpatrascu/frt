//! Each device has a real store, so this tests the same as the app does.

use frt::{Command, CommandError, Query};
use frt_test::{Device, Test};

use {{crate}}::commands::{ClaimTask, CompleteTask, CreateTask};
use {{crate}}::queries::{Finished, OpenTasks};
use {{crate}}::schema::{SCHEMA, TaskId};

/// A device with one open task.
fn device() -> (Device, TaskId) {
    let mut test = Test::new(
        SCHEMA,
        &[OpenTasks::INFO, Finished::INFO],
        &[CreateTask::INFO, CompleteTask::INFO, ClaimTask::INFO],
    );
    let device = test.device();
    let id = TaskId {
        space: device.space,
        id: 1,
    };
    let title = "Paint".into();
    device.run(CreateTask { id, title }).unwrap();
    (device, id)
}

#[test]
fn a_finished_task_is_no_longer_in_the_list() {
    let (device, id) = device();
    let space = device.space;
    let open = device.table(OpenTasks { space }).unwrap();
    assert_eq!(open.at(0).unwrap().title(), "Paint");

    device.run(CompleteTask { id }).unwrap();
    assert!(device.table(OpenTasks { space }).unwrap().is_empty());
    let finished = device.table(Finished { space }).unwrap();
    assert_eq!(finished.at(0).unwrap().tasks(), 1);
}

#[test]
fn a_task_is_claimed_only_once() {
    let (device, id) = device();
    device.run(ClaimTask { id, me: 1 }).unwrap();
    let second = device.run(ClaimTask { id, me: 2 });
    let reason = CommandError::Ensure("somebody else has it already".into());
    assert_eq!(second, Err(reason));
    let open = device.table(OpenTasks { space: id.space }).unwrap();
    assert_eq!(open.at(0).unwrap().owner(), Some(1));
}
