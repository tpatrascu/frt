//! The program `frt`, for whoever writes an app.

mod build;
mod check;
mod key;
mod lock;
mod new;
mod package;
mod program;
mod terminal;
mod test;

use std::process::ExitCode;

const HELP: &str = "\
frt new <folder>          Create an app, with a list of tasks as the example
frt build                 Compile an app, find out what it needs, and sign its package
          --locked        Fail if frt.lock or Cargo.lock is not up to date
          --again         Replace a package of the same version, or make one of a lower one
          --verify <file> Compare this package with the source, and write nothing
frt test [<name>]         Run the tests of an app, with several processes for those with devices
         --runs <number>  How many orders each of them tries
         --seed <seed>    Only the order that has failed
frt key show              Show the key that your packages are signed with, not its secret
frt key new [--password]  Create the key. The first `frt build` does this too
frt key backup            Write the key as 24 words, to keep on paper
frt key restore [--password]
                          Read the 24 words and create the key from them
";

/// Everything that can go wrong is for the developer to read, so it is a text.
type Result<T = (), E = String> = std::result::Result<T, E>;

fn main() -> ExitCode {
    let mut arguments = Vec::new();
    for argument in std::env::args_os().skip(1) {
        match argument.into_string() {
            Ok(argument) => arguments.push(argument),
            Err(argument) => return end(Err(format!("{argument:?} is not UTF-8"))),
        }
    }
    let arguments: Vec<_> = arguments.iter().map(String::as_str).collect();
    end(match &arguments[..] {
        [] | ["help" | "--help" | "-h"] => {
            print!("{HELP}");
            Ok(())
        }
        ["new", rest @ ..] => new::run(rest),
        ["build", rest @ ..] => build::run(rest),
        ["test", rest @ ..] => test::run(rest),
        ["key", rest @ ..] => key::run(rest),
        [other, ..] => Err(format!("there is no command `{other}`\n\n{HELP}")),
    })
}

fn end(result: Result) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(text) => {
            eprintln!("error: {text}");
            ExitCode::FAILURE
        }
    }
}
