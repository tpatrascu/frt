//! What the app shows. The queries are checked against `schema.sql` while it is compiled.

frt::queries! {
    live_query! {
        OpenTasks(space: u64) -> OpenTask { key: id, order: title }
        = "SELECT id, title, owner FROM tasks WHERE space = $space AND NOT done"
    }

    live_query! {
        Finished(space: u64) -> FinishedCount { key: () }
        = "SELECT count(*) AS tasks FROM tasks WHERE space = $space AND done"
    }
}
