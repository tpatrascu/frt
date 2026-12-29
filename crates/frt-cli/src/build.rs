//! `frt build`: from the folder of an app to a package.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use frt_items::Numbered;
use frt_package::{PROJECT_PATH, Project, ProjectDatabase, parse_project};

use crate::Result;
use crate::key::KeyFolder;
use crate::program::{Used, compile, databases};

pub fn run(arguments: &[&str]) -> Result {
    if let Some(argument) = arguments.first() {
        return Err(format!("`frt build` has no option `{argument}`"));
    }
    let folder = Path::new(".");
    let project = read_project(folder)?;
    KeyFolder::of_user()?.for_build()?;
    let program = compile(folder)?;
    let databases = databases(folder, &project, &program)?;
    for (database, used) in project.databases.iter().zip(&databases) {
        report(database, used, project.databases.len() > 1);
    }
    Ok(())
}

fn report(database: &ProjectDatabase, used: &Used, with_name: bool) {
    if with_name {
        println!("  {}", database.name);
    }
    for (no, need) in used.list.iter().enumerate() {
        println!("  {:<8} {need}", if no == 0 { "needs" } else { "" });
    }
    let Numbered {
        queries,
        live,
        statements,
    } = &used.numbered;
    let plural = if statements.len() == 1 { "" } else { "s" };
    println!(
        "  queries  {} live, {} other, {} statement{plural}",
        live.len(),
        queries.len(),
        statements.len()
    );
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
