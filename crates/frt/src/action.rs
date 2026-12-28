//! What the user does with an element.

use std::fmt;

use frt_app::{Command, CommandRunner, Result, Saved};

type Done = Box<dyn FnOnce(Result<Saved>) + Send>;
type Run = Box<dyn FnOnce(&CommandRunner, Done)>;

/// Any command of the app with its data. An element makes one when it is used.
///
/// ```
/// # #[derive(Debug, Clone)] struct CompleteTask { id: u64 }
/// # impl frt::Command for CompleteTask {
/// #     const INFO: frt::CommandInfo = frt::CommandInfo {
/// #         name: "complete_task", done_when: frt::DoneWhen::Saved, retry: false, statements: &[],
/// #     };
/// #     fn run(&self, _: &mut frt::Stage) -> frt::Result { Ok(()) }
/// # }
/// let action = frt::Action::from(CompleteTask { id: 5 });
/// assert_eq!(format!("{action:?}"), "CompleteTask { id: 5 }");
/// ```
pub struct Action {
    text: String,
    run: Run,
}

impl Action {
    /// Run the command after all earlier ones. `done` gets the result on the thread of the commands.
    pub fn run(self, runner: &CommandRunner, done: impl FnOnce(Result<Saved>) + Send + 'static) {
        (self.run)(runner, Box::new(done));
    }
}

impl<C: Command> From<C> for Action {
    fn from(command: C) -> Self {
        Self {
            text: format!("{command:?}"),
            run: Box::new(move |runner, done| runner.run(command, done)),
        }
    }
}

impl fmt::Debug for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}
