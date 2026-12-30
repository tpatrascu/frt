//! Each device has a real store, so this tests the same as the app does.

use frt::CommandError;
use frt_test::{Device, Test};

use {{crate}}::commands::{ClaimTask, CompleteTask, CreateTask};
use {{crate}}::queries::{Finished, OpenTasks};
use {{crate}}::schema::{SCHEMA, TaskId};

/// A device with one open task.
fn device() -> (Device, TaskId) {
    let device = Test::new(SCHEMA).device("Ana");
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

/// Ana's device is the home, so it decides who was first.
#[frt::test]
fn two_people_claim_the_same_task(t: &mut Test) -> frt::Result<()> {
    let (ana, bob) = t.two_devices("Project X");
    let id = TaskId {
        space: ana.space,
        id: 1,
    };
    let title = "Paint".into();
    ana.run(CreateTask { id, title })?;
    t.settle();

    t.disconnect(&bob);
    ana.run(ClaimTask { id, me: ana.id })?;
    bob.run(ClaimTask { id, me: bob.id })?;
    t.connect(&bob);
    assert_eq!(t.conflicts(&bob).len(), 1);
    let open = bob.table(OpenTasks { space: bob.space })?;
    assert_eq!(open.at(0).unwrap().owner(), Some(ana.id));
    Ok(())
}
