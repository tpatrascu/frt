//! `frt new`: writes an app that works, as a start.

use std::fs;
use std::path::{Component, Path, PathBuf};

use frt_package::validate_app_name;

use crate::Result;

/// The files of the example. `{{...}}` is replaced.
const FILES: &[(&str, &str)] = &[
    (".gitignore", include_str!("../templates/tasks/gitignore")),
    ("Cargo.toml", include_str!("../templates/tasks/Cargo.toml")),
    ("frt.toml", include_str!("../templates/tasks/frt.toml")),
    ("schema.sql", include_str!("../templates/tasks/schema.sql")),
    ("src/lib.rs", include_str!("../templates/tasks/src/lib.rs")),
    (
        "src/main.rs",
        include_str!("../templates/tasks/src/main.rs"),
    ),
    (
        "src/queries.rs",
        include_str!("../templates/tasks/src/queries.rs"),
    ),
    (
        "src/commands.rs",
        include_str!("../templates/tasks/src/commands.rs"),
    ),
    (
        "src/screens/mod.rs",
        include_str!("../templates/tasks/src/screens/mod.rs"),
    ),
    (
        "src/screens/tasks.rs",
        include_str!("../templates/tasks/src/screens/tasks.rs"),
    ),
    (
        "tests/tasks.rs",
        include_str!("../templates/tasks/tests/tasks.rs"),
    ),
];

/// Until the library is published, an app refers to the repository that this program was built from.
const REPOSITORY: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

/// Names that a crate cannot have, because Rust or the example uses them.
const TAKEN: &[&str] = &[
    "alloc",
    "core",
    "frt",
    "frt-app",
    "frt-test",
    "frt-ui",
    "proc-macro",
    "std",
    "test",
];

pub fn run(arguments: &[&str]) -> Result {
    let [folder] = arguments else {
        return Err("say where: `frt new tasks` creates the folder `tasks`".into());
    };
    if folder.starts_with('-') {
        return Err(format!("`frt new` has no option `{folder}`"));
    }
    let folder = Path::new(folder);
    let Some(Component::Normal(name)) = folder.components().next_back() else {
        return Err(format!("{} is no name for a new folder", folder.display()));
    };
    let name = name.to_str().unwrap_or_default();
    check_name(name)?;
    let repository = PathBuf::from(REPOSITORY)
        .canonicalize()
        .map_err(|err| format!("cannot find the library at {REPOSITORY}: {err}"))?;
    // In a TOML string, these would need an escape.
    let repository = repository.to_str();
    let Some(repository) = repository.filter(|path| !path.contains(['"', '\\'])) else {
        return Err(format!(
            "the path of the library has a special character: {repository:?}"
        ));
    };
    let title = title(name);
    validate_app_name(&title, 1).map_err(|err| err.message)?;

    create_folder(folder)?;
    for (path, content) in FILES {
        let content = content
            .replace("{{name}}", name)
            .replace("{{title}}", &title)
            .replace("{{crate}}", &name.replace('-', "_"))
            .replace("{{frt}}", repository);
        let path = folder.join(path);
        let parent = path.parent().expect("each file is in the folder");
        fs::create_dir_all(parent)
            .and_then(|()| fs::write(&path, content))
            .map_err(|err| format!("cannot write {}: {err}", path.display()))?;
    }
    println!(
        "Created {folder}. Next:\n\n  cd {folder}\n  cargo test\n  frt build",
        folder = folder.display()
    );
    Ok(())
}

/// The name of a crate, which is also a name in Rust.
fn check_name(name: &str) -> Result {
    let is_letter = |byte: u8| byte.is_ascii_lowercase();
    let fits = |byte: u8| is_letter(byte) || byte.is_ascii_digit() || byte == b'-' || byte == b'_';
    if name.len() > 60 || !name.bytes().all(fits) || !name.bytes().next().is_some_and(is_letter) {
        return Err(format!(
            "'{name}' cannot be the name of an app. Use lower case letters, digits, `-` and `_`, \
             beginning with a letter, such as `my-tasks`"
        ));
    }
    if TAKEN.contains(&name) || is_keyword(name) {
        return Err(format!(
            "'{name}' has a meaning in Rust or FRT. Use another name"
        ));
    }
    Ok(())
}

fn is_keyword(name: &str) -> bool {
    const KEYWORDS: &str = "abstract as async await become box break const continue crate do dyn \
                            else enum extern false final fn for gen if impl in let loop macro match \
                            mod move mut override priv pub ref return self static struct super trait \
                            true try type typeof unsafe unsized use virtual where while yield";
    KEYWORDS.split(' ').any(|keyword| keyword == name)
}

/// `my-tasks` becomes `My tasks`.
fn title(name: &str) -> String {
    let text = name.replace(['-', '_'], " ");
    let mut chars = text.trim().chars();
    let first = chars.next().map(|char| char.to_ascii_uppercase());
    first.into_iter().chain(chars).collect()
}

/// An empty folder is fine, for example one that a version control has just made.
fn create_folder(folder: &Path) -> Result {
    let error = |err| format!("cannot create {}: {err}", folder.display());
    match fs::read_dir(folder) {
        Ok(mut entries) => match entries.next() {
            None => Ok(()),
            Some(_) => Err(format!(
                "{} is there already and not empty. Nothing was changed",
                folder.display()
            )),
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(folder).map_err(error)
        }
        Err(err) => Err(error(err)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_names_of_crates_are_accepted() {
        for name in ["tasks", "my-tasks", "a", "x2_b"] {
            check_name(name).unwrap();
        }
        for name in [
            "", "Tasks", "2do", "-a", "a b", "a.b", "über", "test", "match", "frt",
        ] {
            check_name(name).unwrap_err();
        }
        assert_eq!(title("my-long_list"), "My long list");
    }
}
