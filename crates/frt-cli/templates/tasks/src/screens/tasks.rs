use std::sync::Arc;

use frt::ui::{Binding, Column, Element, KeyedListConfig, Label, TextInput};
use frt::{Action, ColumnMask, Cx, LiveTable};

use crate::commands::{ClaimTask, CompleteTask, CreateTask};
use crate::queries::{Finished, OpenTasks, OpenTasksKey};
use crate::schema::TaskId;

/// An element is updated only if one of its columns has changed. These are the positions in the
/// query.
const TITLE: ColumnMask = ColumnMask::of(1);
const OWNER: ColumnMask = ColumnMask::of(2);
const FINISHED: ColumnMask = ColumnMask::of(0);

/// All open tasks of a space, with a field for a new one.
pub fn task_list(cx: &mut Cx) -> impl Element<Action> + use<> {
    let (space, me) = (cx.space, cx.me);

    let finished = cx.live(&Finished { space });
    let finished = Binding::query(
        finished,
        FINISHED,
        "".into(),
        |table: &LiveTable<Finished>| {
            let count = table.at(0).map_or(0, |row| row.tasks());
            Arc::from(format!("{count} finished"))
        },
    );

    let size = KeyedListConfig::new(36.0, 480.0, 640.0);
    let tasks = cx.list(&OpenTasks { space }, size, move |row| {
        let id = move |key: &OpenTasksKey| TaskId { space, id: key.id };
        row.checkbox(
            ColumnMask::EMPTY,
            |_| false,
            Some(Box::new(move |key, _| CompleteTask { id: id(key) }.into())),
        );
        row.label(TITLE, |task| task.title().into());
        row.when_badge(OWNER, |task| task.owner().is_some(), "Taken");
        row.button("I do it", move |key| ClaimTask { id: id(key), me }.into());
    });

    Column::new()
        .padding(16.0)
        .gap(8.0)
        .child(
            TextInput::new("")
                .with_placeholder("New task")
                .on_enter(move |title| {
                    let id = TaskId {
                        space,
                        id: frt::new_id(),
                    };
                    CreateTask { id, title }.into()
                }),
        )
        .child(tasks)
        .child(Label::new(finished))
}
