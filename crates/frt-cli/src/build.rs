//! `frt build`: from the folder of an app to a package.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::process::Command;

use frt_package::{PROJECT_PATH, Project, parse_project};

use crate::Result;
use crate::key::KeyFolder;

/// The profile in the `Cargo.toml` of an app.
const PROFILE: &str = "frt-package";

pub fn run(arguments: &[&str]) -> Result {
    if let Some(argument) = arguments.first() {
        return Err(format!("`frt build` has no option `{argument}`"));
    }
    let folder = Path::new(".");
    read_project(folder)?;
    KeyFolder::of_user()?.for_build()?;
    compile(folder)
}

fn read_project(folder: &Path) -> Result<Project> {
    let bytes = fs::read(folder.join(PROJECT_PATH)).map_err(|err| match err.kind() {
        ErrorKind::NotFound => format!(
            "there is no {PROJECT_PATH} here. Run this in the folder of an app, or create one with \
             `frt new`"
        ),
        _ => format!("cannot read {PROJECT_PATH}: {err}"),
    })?;
    parse_project(&bytes).map_err(|err| err.to_string())
}

fn compile(folder: &Path) -> Result {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let status = Command::new(cargo)
        .args(["build", "--profile", PROFILE])
        .current_dir(folder)
        .status()
        .map_err(|err| format!("cannot start cargo: {err}"))?;
    match status.success() {
        true => Ok(()),
        false => Err("the app does not compile, so there is no package".into()),
    }
}
