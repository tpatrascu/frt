//! `frt test`: the tests of cargo, with several processes for those with devices, and a summary.

use std::path::PathBuf;
use std::process::Command;
use std::time::Instant;

use crate::Result;

/// Runs the tests of the app in this folder.
pub fn run(arguments: &[&str]) -> Result {
    let options = Options::read(arguments)?;
    if !PathBuf::from("Cargo.toml").exists() {
        return Err("there is no Cargo.toml in this folder. Begin with `frt new`".into());
    }
    let folder = Folder::new()?;
    let mut cargo = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    cargo.arg("test").args(options.name);
    cargo.env("FRT_SUMMARY", &folder.0);
    let processors = std::thread::available_parallelism().map_or(1, usize::from);
    cargo.env("FRT_PROCESSES", processors.to_string());
    if let Some(runs) = options.runs {
        cargo.env("FRT_RUNS", runs.to_string());
    }
    if let Some(seed) = options.seed {
        cargo.env("FRT_SEED", format!("0x{seed:06x}"));
    }
    let begin = Instant::now();
    let status = cargo.status();
    let status = status.map_err(|err| format!("cannot start cargo: {err}"))?;
    let tests = folder.read()?;
    print!("{}", summary(&tests, begin.elapsed().as_secs_f64()));
    match status.success() {
        true => Ok(()),
        false => Err("not all tests have passed".into()),
    }
}

#[derive(Debug, Default, PartialEq)]
struct Options<'a> {
    name: Option<&'a str>,
    runs: Option<u32>,
    seed: Option<u32>,
}

impl<'a> Options<'a> {
    fn read(arguments: &[&'a str]) -> Result<Self> {
        let mut options = Self::default();
        let mut rest = arguments.iter();
        while let Some(&argument) = rest.next() {
            let mut number = || {
                let text = rest.next().ok_or(format!("{argument} needs a number"))?;
                let number = match text.strip_prefix("0x") {
                    Some(digits) => u32::from_str_radix(digits, 16),
                    None => text.parse(),
                };
                number.map_err(|_| format!("{argument} {text}: this is not a number"))
            };
            let twice = match argument {
                "--runs" => match number()? {
                    0 => return Err("--runs 0: a test needs at least one run".into()),
                    runs => options.runs.replace(runs).is_some(),
                },
                "--seed" => options.seed.replace(number()?).is_some(),
                _ if argument.starts_with('-') => {
                    return Err(format!(
                        "frt test has no option {argument}. It has --runs <number> and --seed <seed>"
                    ));
                }
                name => options.name.replace(name).is_some(),
            };
            if twice {
                return Err(format!("{argument}: this is there twice"));
            }
        }
        Ok(options)
    }
}

/// A test with devices, as `frt-test` reports it.
#[derive(Debug, Clone, PartialEq)]
struct Tested {
    name: String,
    passed: bool,
    runs: u64,
    ms: u64,
    seed: Option<String>,
}

impl Tested {
    fn read(line: &str) -> Option<Self> {
        let parts: Vec<_> = line.trim_end().splitn(5, ' ').collect();
        let [result, runs, ms, seed, name] = parts[..] else {
            return None;
        };
        Some(Self {
            name: name.into(),
            passed: result == "passed",
            runs: runs.parse().ok()?,
            ms: ms.parse().ok()?,
            seed: (seed != "-").then(|| seed.into()),
        })
    }
}

fn summary(tests: &[Tested], seconds: f64) -> String {
    if tests.is_empty() {
        return "No test with devices has run. They begin with #[frt::test].\n".into();
    }
    let runs: u64 = tests.iter().map(|test| test.runs).sum();
    let plural = |count: usize| if count == 1 { "test" } else { "tests" };
    let mut text = format!(
        "{} {} with devices, {runs} runs, {seconds:.1} s\n",
        tests.len(),
        plural(tests.len())
    );
    let mut failed: Vec<_> = tests.iter().filter(|test| !test.passed).collect();
    failed.sort_by(|a, b| a.name.cmp(&b.name));
    for test in &failed {
        let repeat = match &test.seed {
            Some(seed) => format!("frt test {} --seed {seed}", test.name),
            None => format!("frt test {}   (without any disturbance)", test.name),
        };
        text += &format!("  failed: {repeat}\n");
    }
    // Whoever waits for a long time wants to know for what.
    let slowest = tests.iter().max_by_key(|test| test.ms);
    if let Some(slowest) = slowest.filter(|test| test.ms >= 10_000) {
        let seconds = slowest.ms / 1_000;
        text += &format!("  slowest: {} with {seconds} s\n", slowest.name);
    }
    text
}

/// Where the tests write what they have done. It is deleted at the end.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Result<Self> {
        let path = std::env::temp_dir().join(format!("frt_summary_{}", std::process::id()));
        let created = std::fs::create_dir(&path);
        created.map_err(|err| format!("cannot create {}: {err}", path.display()))?;
        Ok(Self(path))
    }

    fn read(&self) -> Result<Vec<Tested>> {
        let error = |err: std::io::Error| format!("cannot read {}: {err}", self.0.display());
        let mut tests = Vec::new();
        for file in std::fs::read_dir(&self.0).map_err(error)? {
            let text = std::fs::read_to_string(file.map_err(error)?.path()).map_err(error)?;
            tests.extend(text.lines().filter_map(Tested::read));
        }
        Ok(tests)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_are_read() {
        let read = |arguments: &[&'static str]| Options::read(arguments);
        assert_eq!(read(&[]), Ok(Options::default()));
        let all = Options {
            name: Some("claims"),
            runs: Some(1_000),
            seed: Some(0x3f9a21),
        };
        let arguments = ["--runs", "1000", "claims", "--seed", "0x3f9a21"];
        assert_eq!(read(&arguments), Ok(all));
        for (wrong, reason) in [
            (&["--runs"][..], "needs a number"),
            (&["--runs", "many"], "not a number"),
            (&["--runs", "0"], "at least one"),
            (&["--run", "3"], "has no option"),
            (&["one", "two"], "twice"),
        ] {
            let err = read(wrong).unwrap_err();
            assert!(err.contains(reason), "{wrong:?}: {err}");
        }
    }

    #[test]
    fn a_summary_says_how_to_repeat() {
        let lines = "passed 20 310 - claims::one\nfailed 1000 12400 0x3f9a21 claims::two\n\
                     failed 20 10 - three\nnonsense\n";
        let tests: Vec<_> = lines.lines().filter_map(Tested::read).collect();
        let expected = "\
3 tests with devices, 1040 runs, 13.0 s
  failed: frt test claims::two --seed 0x3f9a21
  failed: frt test three   (without any disturbance)
  slowest: claims::two with 12 s
";
        assert_eq!(summary(&tests, 13.04), expected);
        assert!(summary(&[], 1.0).contains("#[frt::test]"));
    }
}
