//! Room for SQL that is nested very deeply.

use std::panic::resume_unwind;

/// Enough for the longest texts that are allowed, also without optimizations. Only what is used
/// takes memory.
const STACK_BYTES: usize = 256 << 20;

/// Work with the syntax tree of a text from an app.
///
/// `1+1+1` is a tree with a level for each operator, and printing, comparing and even dropping it
/// calls itself for each level. An app could otherwise end the whole process with a long text.
pub(crate) fn with_deep_stack<T: Send>(
    work: impl FnOnce() -> Result<T, String> + Send,
) -> Result<T, String> {
    std::thread::scope(|scope| {
        // The package checker runs in Profile::App, which forbids prctl(PR_SET_NAME).
        let thread = std::thread::Builder::new().stack_size(STACK_BYTES);
        let thread = thread.spawn_scoped(scope, work);
        let thread = thread.map_err(|err| format!("no thread for the parser: {err}"))?;
        thread.join().unwrap_or_else(|panic| resume_unwind(panic))
    })
}
