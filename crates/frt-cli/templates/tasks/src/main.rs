use frt::App;

use {{crate}}::screens;

#[frt::app]
fn app(app: &mut App) {
    app.pane("tasks", screens::tasks::task_list);
}
