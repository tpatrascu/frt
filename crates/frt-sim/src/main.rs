//! Random runs that compare `frt-sync` with a simple version of the same rules.

mod bytes;
mod memory;
mod reference;
mod rng;
mod run;
mod script;
mod tables;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::process::ExitCode;
use std::time::Instant;

use run::Counts;

const USAGE: &str = "usage: frt-sim [--store memory] [--runs NUMBER] [--seed NUMBER]";

struct Options {
    runs: u64,
    /// The seed of the first run. Each further one adds 1.
    seed: u64,
}

fn options(mut arguments: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut options = Options {
        runs: 1_000,
        seed: 1,
    };
    while let Some(name) = arguments.next() {
        let value = arguments.next().ok_or(USAGE)?;
        let number = || value.parse().map_err(|_| format!("{name} needs a number"));
        match name.as_str() {
            "--store" if value == "memory" => {}
            "--store" => return Err(format!("unknown store '{value}'. So far there is: memory")),
            "--runs" => options.runs = number()?,
            "--seed" => options.seed = number()?,
            _ => return Err(USAGE.into()),
        }
    }
    Ok(options)
}

fn main() -> ExitCode {
    match options(std::env::args().skip(1)).and_then(|options| run_all(&options)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(text) => {
            eprintln!("{text}");
            ExitCode::FAILURE
        }
    }
}

fn run_all(options: &Options) -> Result<(), String> {
    let schema = tables::schema();
    let mut counts = Counts::default();
    let start = Instant::now();
    println!("{} runs from seed {}", options.runs, options.seed);
    for number in 0..options.runs {
        let seed = options.seed.wrapping_add(number);
        // A panic of the library is a failure too, and must not hide the seed.
        catch_unwind(AssertUnwindSafe(|| run::run(&schema, seed, &mut counts)))
            .unwrap_or_else(|_| Err("panic, see above".into()))
            .map_err(|err| {
                format!("{err}\n\nfailed. Repeat it with: --store memory --runs 1 --seed {seed}")
            })?;
    }
    println!("{} changes in {:.1?}", counts.changes, start.elapsed());
    for (name, count) in counts.outcomes() {
        println!("{count:>12} {name}");
    }
    println!("{:>12} altered bytes accepted", counts.decoded.accepted);
    println!("{:>12} altered bytes refused", counts.decoded.refused);
    // Too few runs say nothing about how often something happens.
    let rare = counts.too_rare();
    if options.runs >= 1_000 && !rare.is_empty() {
        return Err(format!("failed: happened too rarely: {}", rare.join(", ")));
    }
    Ok(())
}
