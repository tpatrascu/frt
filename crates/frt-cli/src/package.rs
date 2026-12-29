//! The files of a package, and the folder with all finished ones.

use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use frt_package::index::DEFAULT_MAX_TOTAL_BYTES;
use frt_package::verify::{PackageReader, VerifiedHeader, verify_file};
use frt_package::{
    Manifest, PROJECT_PATH, Project, SigningKey, pack_entries_to_vec, validate_path,
};

use crate::Result;

/// Below the folder of the app.
const PACKAGES: &str = "target/frt";
/// Everything in them goes into the package as it is.
const FOLDERS: [&str; 3] = ["assets", "interfaces", "migrations"];

/// The path in the package, and the content.
pub type Files = Vec<(String, Vec<u8>)>;

/// The files that the developer has written for the package.
pub fn own_files(folder: &Path) -> Result<Files> {
    let mut files = Vec::new();
    let mut left = DEFAULT_MAX_TOTAL_BYTES;
    for name in FOLDERS {
        let path = folder.join(name);
        match fs::symlink_metadata(&path) {
            Ok(_) => add(&path, name, &mut files, &mut left)?,
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => return Err(format!("cannot look at {name}: {err}")),
        }
    }
    Ok(files)
}

fn add(path: &Path, name: &str, files: &mut Files, left: &mut u64) -> Result {
    let error = |err| format!("cannot read {name}: {err}");
    let found = fs::symlink_metadata(path).map_err(error)?;
    if found.is_dir() {
        for entry in fs::read_dir(path).map_err(error)? {
            let entry = entry.map_err(error)?;
            let Ok(file) = entry.file_name().into_string() else {
                let file = entry.file_name();
                return Err(format!(
                    "the name of {name}/{} is not UTF-8",
                    file.display()
                ));
            };
            // Editors and file managers leave them behind.
            if !file.starts_with('.') {
                add(&entry.path(), &format!("{name}/{file}"), files, left)?;
            }
        }
        return Ok(());
    }
    if !found.is_file() {
        return Err(format!(
            "{name} is a link or a device. A package can only contain files"
        ));
    }
    validate_path(name).map_err(|err| format!("{name} cannot be in a package: {err}"))?;
    let rest = left.checked_sub(found.len());
    *left = rest.ok_or_else(|| {
        let limit = DEFAULT_MAX_TOTAL_BYTES >> 20;
        format!("with {name}, the package is larger than {limit} MiB")
    })?;
    files.push((name.into(), fs::read(path).map_err(error)?));
    Ok(())
}

/// The finished packages of an app.
pub struct Packages<'a> {
    folder: PathBuf,
    project: &'a Project,
}

impl<'a> Packages<'a> {
    pub fn new(folder: &Path, project: &'a Project) -> Self {
        Self {
            folder: folder.join(PACKAGES),
            project,
        }
    }

    /// `tasks-14.frt`
    fn file(&self) -> String {
        let name = self.project.name.to_lowercase();
        let words = name.split(|char: char| !char.is_alphanumeric());
        let words: Vec<_> = words.filter(|word| !word.is_empty()).collect();
        let name = if words.is_empty() {
            "app".into()
        } else {
            words.join("-")
        };
        format!("{name}-{}.frt", self.project.version)
    }

    /// Whoever has installed a version never gets another package with the same or a lower one.
    pub fn check_version(&self, publisher: &[u8; 32]) -> Result {
        let Project {
            version,
            version_line,
            ..
        } = self.project;
        let hint = |last: u64| {
            format!(
                "{PROJECT_PATH} line {version_line}: there is a package of version {last} already. \
                 Write `version = {}`, or use `frt build --again` if nobody has it yet",
                last + 1
            )
        };
        match self.last_version(publisher)? {
            Some(last) if last >= *version => Err(hint(last)),
            // It belongs to another app, or is damaged.
            _ if self.folder.join(self.file()).exists() => Err(format!(
                "{PACKAGES}/{} exists, but is not a package of this app. Move it away, or use \
                 `frt build --again` to replace it",
                self.file()
            )),
            _ => Ok(()),
        }
    }

    fn last_version(&self, publisher: &[u8; 32]) -> Result<Option<u64>> {
        let error = |err| format!("cannot read {PACKAGES}: {err}");
        let entries = match fs::read_dir(&self.folder) {
            Ok(entries) => entries,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(error(err)),
        };
        let mut last = None;
        for entry in entries {
            let path = entry.map_err(error)?.path();
            if path.extension().is_none_or(|extension| extension != "frt") {
                continue;
            }
            let manifest = manifest(&path);
            let app = manifest.map(|manifest| manifest.app);
            if let Some(app) = app
                && app.publisher == *publisher
                && app.name == self.project.name
            {
                last = last.max(Some(app.version));
            }
        }
        Ok(last)
    }

    /// Sign the files and write the package. It is never there in part.
    pub fn write(&self, files: &Files, key: &SigningKey) -> Result<Written> {
        let entries: Vec<_> = (files.iter())
            .map(|(path, content)| (&**path, &**content))
            .collect();
        let (bytes, _) = pack_entries_to_vec(&entries, key).map_err(|err| err.to_string())?;
        let file = self.file();
        let path = format!("{PACKAGES}/{file}");
        let error = |err| format!("cannot write {path}: {err}");
        fs::create_dir_all(&self.folder).map_err(error)?;
        let part = self.folder.join(format!(".{file}.part"));
        let written = fs::write(&part, &bytes);
        let written = written.and_then(|()| fs::rename(&part, self.folder.join(&file)));
        if written.is_err() {
            // The error of writing says more.
            _ = fs::remove_file(&part);
        }
        written.map_err(error)?;
        Ok(Written {
            path,
            bytes: bytes.len(),
        })
    }
}

pub struct Written {
    /// From the folder of the app.
    pub path: String,
    pub bytes: usize,
}

/// `None` if it is no package that anybody could install.
fn manifest(path: &Path) -> Option<Manifest> {
    let reader = PackageReader::open(File::open(path).ok()?).ok()?;
    reader.header().parse_manifest().ok()
}

/// A package from somebody else, to find out whether it comes from this source.
pub struct Other {
    path: PathBuf,
    header: VerifiedHeader,
}

impl Other {
    pub fn read(path: &Path) -> Result<Self> {
        let header = verify_file(path).map_err(|err| format!("{}: {err}", path.display()))?;
        Ok(Self {
            path: path.into(),
            header,
        })
    }

    pub fn publisher(&self) -> [u8; 32] {
        *self.header.publisher()
    }

    /// Compare everything but the signature, which only the publisher can make.
    pub fn compare(&self, files: &Files) -> Result {
        let mut different = Vec::new();
        for (path, content) in files {
            let hash = *blake3::hash(content).as_bytes();
            match self.header.entry(path) {
                Some(entry) if entry.hash == hash => {}
                Some(_) => different.push(format!("  {path} is different")),
                None => different.push(format!("  {path} is only here")),
            }
        }
        for entry in &self.header.index.entries {
            if !files.iter().any(|(path, _)| *path == entry.path) {
                different.push(format!("  {} is only in the package", entry.path));
            }
        }
        if different.is_empty() {
            return Ok(());
        }
        Err(format!(
            "{} was not built from this source, or with other versions of Rust or its linker:\n{}",
            self.path.display(),
            different.join("\n")
        ))
    }
}
