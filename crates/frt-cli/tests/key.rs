//! The key of the publisher: it survives a backup, and nothing shows it.

mod common;

use std::fs::{File, Permissions};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use common::{Ran, TempDir, files, frt, run};

struct Home {
    folder: TempDir,
    /// Everything that was written so far, except the words of a backup.
    written: String,
}

impl Home {
    fn new() -> Self {
        let folder = TempDir::new();
        let written = String::new();
        Self { folder, written }
    }

    fn frt(&mut self, arguments: &[&str], input: &str) -> Ran {
        let ran = run(&mut frt(&self.folder.0), arguments, input);
        if arguments != ["key", "backup"] || !ran.ok {
            self.written += &ran.out;
        }
        self.written += &ran.err;
        ran
    }

    fn key(&self) -> PathBuf {
        self.folder.0.join("frt/publisher.key")
    }

    /// The first line of `frt key show`.
    fn public(&mut self) -> String {
        let shown = self.frt(&["key", "show"], "").success().out;
        shown.lines().next().unwrap().to_owned()
    }
}

/// The secret in all the ways that it could be written by mistake.
fn secrets(key: &Path, words: &str) -> Vec<String> {
    let text = std::fs::read_to_string(key).unwrap();
    let line = text.lines().nth(2).unwrap();
    let hex = line.strip_prefix("secret ").unwrap().to_owned();
    let digits = hex.as_bytes().as_chunks::<2>().0;
    let bytes = digits.iter().map(|pair| {
        let pair = str::from_utf8(pair).unwrap();
        u8::from_str_radix(pair, 16).unwrap()
    });
    let bytes: Vec<_> = bytes.collect();
    let words = words.split_whitespace().filter(|word| !word.contains('.'));
    let words: Vec<_> = words.collect();
    vec![
        // A part is bad enough.
        hex[..16].to_owned(),
        hex[..16].to_uppercase(),
        words[..3].join(" "),
        format!("{:?}", &bytes[..4]).trim_matches(['[', ']']).into(),
    ]
}

#[test]
fn a_key_survives_a_backup_and_is_never_shown() {
    let mut home = Home::new();
    assert!(home.frt(&["key", "show"], "").failure().contains("no key"));
    home.frt(&["key", "backup"], "").failure();
    home.frt(&["key", "new"], "").success();
    let public = home.public();
    assert!(public.starts_with("ed25519:"), "{public}");
    assert!(home.frt(&["key", "show"], "").out.contains("backup:   no"));
    let mode = std::fs::metadata(home.key()).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);

    let words = home.frt(&["key", "backup"], "").success().out;
    assert!(home.frt(&["key", "show"], "").out.contains("backup:   yes"));
    let secrets = secrets(&home.key(), &words);

    // It never replaces a key.
    for arguments in [&["key", "new"][..], &["key", "restore"]] {
        let err = home.frt(arguments, &words).failure();
        assert!(err.contains("there is a key already"), "{err}");
    }
    assert_eq!(home.public(), public);

    let old = home.folder.0.join("old");
    std::fs::rename(home.key(), &old).unwrap();
    let in_one_line = words.replace('\n', " ");
    let mut wrong: Vec<_> = in_one_line.split_whitespace().collect();
    wrong[1] = "abandom";
    home.frt(&["key", "restore"], &wrong.join(" ")).failure();
    home.frt(&["key", "restore"], "").failure();
    assert!(!home.key().exists());
    home.frt(&["key", "restore"], &in_one_line).success();
    assert_eq!(home.public(), public);
    let same = [&old, &home.key()].map(|path| std::fs::read(path).unwrap());
    assert_eq!(same[0], same[1]);

    // With a password, not even the file has it.
    std::fs::remove_file(home.key()).unwrap();
    let input = format!("{in_one_line}\nbattery staple\nbattery staple\n");
    home.frt(&["key", "restore", "--password"], &input)
        .success();
    assert_eq!(home.public(), public);
    let err = home.frt(&["key", "backup"], "battery stable\n").failure();
    assert_eq!(err, "this is not the password");
    let again = home.frt(&["key", "backup"], "battery staple\n").success();
    assert_eq!(again.out, words);
    home.written += &std::fs::read_to_string(home.key()).unwrap();

    // Errors about a damaged file.
    let text = std::fs::read_to_string(&old).unwrap();
    for damaged in [
        text.replace("secret ", "secret 0"),
        text.replace("secret ", "secret"),
        text.replacen("ed25519:", "ed25519:00", 1),
        format!("{text}{text}"),
    ] {
        std::fs::write(home.key(), damaged).unwrap();
        home.frt(&["key", "backup"], "").failure();
    }
    for secret in secrets {
        assert!(!home.written.contains(&secret), "{}", home.written);
    }
    assert!(!home.written.contains("battery"), "{}", home.written);
}

#[test]
fn a_file_that_others_can_read_is_refused() {
    let mut home = Home::new();
    home.frt(&["key", "new"], "").success();
    for mode in [0o640, 0o604, 0o620, 0o644] {
        std::fs::set_permissions(home.key(), Permissions::from_mode(mode)).unwrap();
        let err = home.frt(&["key", "show"], "").failure();
        assert!(err.contains("chmod 600"), "{err}");
    }
    std::fs::set_permissions(home.key(), Permissions::from_mode(0o600)).unwrap();
    home.public();
    // A link could lead anywhere.
    let real = home.folder.0.join("real");
    std::fs::rename(home.key(), &real).unwrap();
    symlink(&real, home.key()).unwrap();
    home.frt(&["key", "show"], "").failure();
}

/// The first build creates the key, and says once per week that there is no backup.
#[test]
fn a_build_reminds_of_the_backup() {
    let mut home = Home::new();
    let app = home.folder.0.join("app");
    std::fs::create_dir_all(app.join("src")).unwrap();
    let manifest = "[package]\nname = \"app\"\nedition = \"2024\"\n\n\
                    [profile.frt-package]\ninherits = \"release\"\n\n[workspace]\n";
    std::fs::write(app.join("Cargo.toml"), manifest).unwrap();
    std::fs::write(app.join("src/main.rs"), "fn main() {}\n").unwrap();
    let project = "[app]\nname = \"App\"\nversion = 1\n";
    std::fs::write(app.join("frt.toml"), project).unwrap();
    let build = |home: &mut Home| {
        let ran = run(
            frt(&home.folder.0)
                .current_dir(&app)
                .env("CARGO_TARGET_DIR", app.join("target")),
            &["build"],
            "",
        );
        home.written += &ran.out;
        home.written += &ran.err;
        ran.err
    };
    let first = build(&mut home);
    assert!(first.contains("key      created"), "{first}");
    assert!(first.contains("has no backup"), "{first}");
    let public = home.public();
    assert!(!build(&mut home).contains("backup"));

    let reminder = File::options()
        .write(true)
        .open(home.folder.0.join("frt/publisher.reminder"))
        .unwrap();
    let days = |days: u64| SystemTime::now() - Duration::from_secs(days * 24 * 60 * 60);
    reminder.set_modified(days(6)).unwrap();
    assert!(!build(&mut home).contains("backup"));
    reminder.set_modified(days(8)).unwrap();
    assert!(build(&mut home).contains("has no backup"));
    assert!(!build(&mut home).contains("backup"));

    let words = home.frt(&["key", "backup"], "").success().out;
    reminder.set_modified(days(8)).unwrap();
    assert!(!build(&mut home).contains("backup"));
    assert_eq!(home.public(), public);

    // Neither the output nor the project has the key.
    for file in files(&app) {
        let content = std::fs::read(&file).unwrap();
        home.written += &String::from_utf8_lossy(&content);
    }
    for secret in secrets(&home.key(), &words) {
        assert!(!home.written.contains(&secret));
    }
}
