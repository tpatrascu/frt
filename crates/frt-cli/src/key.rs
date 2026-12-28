//! The key of the publisher. Whoever has it can publish updates of all their apps, and without it
//! there are no more updates.
//!
//! It is one file with a few lines of text:
//!
//! ```text
//! frt publisher key 1
//! public ed25519:9f3c...
//! secret 5d...                             or with a password:
//! locked argon2id 65536 3 1 <salt> <nonce> <secret>
//! ```

use std::fmt::Write as _;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use argon2::{Algorithm, Argon2, Params, Version};
use bip39::{Language, Mnemonic};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use frt_package::{SigningKey, format_publisher_key, generate_signing_key};

use crate::{Result, terminal};

const HEADER: &str = "frt publisher key 1";
/// 64 MiB and three rounds, more than the usual recommendation. It takes about a tenth of a second.
const COST: [u32; 3] = [64 << 10, 3, 1];
/// Enough for any key, so that another file is not read completely.
const MAX_FILE_BYTES: u64 = 4 << 10;
const WEEK: Duration = Duration::from_secs(7 * 24 * 60 * 60);

pub fn run(arguments: &[&str]) -> Result {
    let folder = KeyFolder::of_user()?;
    let with_password = |rest: &[&str]| match rest {
        [] => Ok(false),
        ["--password"] => Ok(true),
        _ => Err("the only option is --password".to_owned()),
    };
    match arguments {
        ["new", rest @ ..] => {
            let with_password = with_password(rest)?;
            folder.must_be_free()?;
            let key = generate_signing_key().map_err(|err| err.to_string())?;
            folder.create(&key, with_password)?;
            println!("Created {}", folder.key().display());
            println!("{}", public(&key));
            println!("\nWithout it, you cannot publish updates. Run `frt key backup` now.");
        }
        ["show"] => {
            let stored = folder.read()?.ok_or_else(missing)?;
            println!("{}", stored.public);
            println!("in {}", folder.key().display());
            let locked = matches!(stored.secret, Secret::Locked { .. });
            println!("password: {}", if locked { "yes" } else { "no" });
            let backup = folder.has_backup(&stored.public);
            println!("backup:   {}", if backup { "yes" } else { "no" });
        }
        ["backup"] => {
            let stored = folder.read()?.ok_or_else(missing)?;
            let key = stored.unlock()?;
            let words = words(&key)?;
            eprintln!(
                "Write these 24 words down, and keep them where nobody else finds them. Whoever has \
                 them can publish updates of your apps.\n"
            );
            for (no, line) in words.chunks(6).enumerate() {
                println!("{:2}. {}", no * 6 + 1, line.join(" "));
            }
            folder.note_backup(&stored.public)?;
        }
        ["restore", rest @ ..] => {
            let with_password = with_password(rest)?;
            folder.must_be_free()?;
            let key = from_words(&terminal::secret("The 24 words, in one line")?)?;
            folder.create(&key, with_password)?;
            // Otherwise there would be no words.
            folder.note_backup(&public(&key))?;
            println!("Restored {}", public(&key));
        }
        _ => return Err("use `frt key show`, `new`, `backup` or `restore`".into()),
    }
    Ok(())
}

fn missing() -> String {
    "you have no key yet. `frt key new` creates one, and `frt key restore` reads a backup".into()
}

fn public(key: &SigningKey) -> String {
    format_publisher_key(&key.verifying_key().to_bytes())
}

fn words(key: &SigningKey) -> Result<Vec<&'static str>> {
    let words = Mnemonic::from_entropy_in(Language::English, key.as_bytes());
    let words = words.map_err(|_| "the key does not fit into 24 words")?;
    Ok(words.words().collect())
}

/// The numbers of the lines can be there too. Errors never repeat a word, because it could be right.
fn from_words(text: &str) -> Result<SigningKey> {
    let is_number = |word: &&str| word.trim_end_matches('.').parse::<u8>().is_ok();
    let words = text.split_whitespace().filter(|word| !is_number(word));
    let words: Vec<_> = words.map(str::to_lowercase).collect();
    if words.len() != 24 {
        return Err(format!("these are {} words instead of 24", words.len()));
    }
    let found = Mnemonic::parse_in_normalized(Language::English, &words.join(" "));
    let found = found.map_err(|err| match err {
        bip39::Error::UnknownWord(no) => format!("word {} is not in the list", no + 1),
        _ => "a word is wrong, or two are in the wrong order".into(),
    })?;
    let secret = <[u8; 32]>::try_from(found.to_entropy());
    let secret = secret.map_err(|_| "these words are no key")?;
    Ok(SigningKey::from_bytes(&secret))
}

/// Where everything about the key is.
pub struct KeyFolder(PathBuf);

impl KeyFolder {
    /// `~/.config/frt`, or in `XDG_CONFIG_HOME`.
    pub fn of_user() -> Result<Self> {
        let absolute = |name| {
            let path = std::env::var_os(name).map(PathBuf::from);
            path.filter(|path| path.is_absolute())
        };
        let config = absolute("XDG_CONFIG_HOME");
        let config = config.or_else(|| Some(absolute("HOME")?.join(".config")));
        let config = config.ok_or("neither XDG_CONFIG_HOME nor HOME says where the key belongs")?;
        Ok(Self(config.join("frt")))
    }

    fn key(&self) -> PathBuf {
        self.0.join("publisher.key")
    }

    /// Contains the public key that has a backup, so that it does not count for another one.
    fn backup(&self) -> PathBuf {
        self.0.join("publisher.backup")
    }

    /// Changed whenever somebody was told that there is no backup.
    fn reminder(&self) -> PathBuf {
        self.0.join("publisher.reminder")
    }

    /// The key for signing. The first call creates it.
    pub fn for_build(&self) -> Result<SigningKey> {
        let (public, key) = match self.read()? {
            Some(stored) => (stored.public.clone(), stored.unlock()?),
            None => {
                let key = generate_signing_key().map_err(|err| err.to_string())?;
                self.create(&key, false)?;
                eprintln!("  key      created in {}", self.key().display());
                (public(&key), key)
            }
        };
        self.remind(&public)?;
        Ok(key)
    }

    /// Say once per week that there is no backup.
    fn remind(&self, public: &str) -> Result {
        let is_recent = || {
            let last = fs::metadata(self.reminder()).ok()?.modified().ok()?;
            // If the clock was wrong then, an additional reminder does no harm.
            Some(SystemTime::now().duration_since(last).ok()? < WEEK)
        };
        if self.has_backup(public) || is_recent().unwrap_or(false) {
            return Ok(());
        }
        eprintln!(
            "  key      has no backup. If it is lost, you cannot publish updates: `frt key backup`"
        );
        write_note(&self.reminder(), "")?;
        // Writing nothing into an empty file does not change its time.
        let touched = File::options().write(true).open(self.reminder());
        let touched = touched.and_then(|file| file.set_modified(SystemTime::now()));
        touched.map_err(|err| format!("cannot change {}: {err}", self.reminder().display()))
    }

    fn must_be_free(&self) -> Result {
        match fs::symlink_metadata(self.key()) {
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
            Err(err) => Err(format!("cannot look at {}: {err}", self.key().display())),
            Ok(_) => Err(format!(
                "there is a key already: {}. Without it, you cannot publish updates, so it is never \
                 replaced. Make a backup and move it away first",
                self.key().display()
            )),
        }
    }

    /// `None` if there is no key yet.
    fn read(&self) -> Result<Option<Stored>> {
        let path = self.key();
        let options = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(&path);
        let file = match options {
            Ok(file) => file,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(format!("cannot open {}: {err}", path.display())),
        };
        let path = path.display();
        let found = file.metadata();
        let found = found.map_err(|err| format!("cannot look at {path}: {err}"))?;
        // SAFETY: it cannot fail.
        let me = unsafe { libc::geteuid() };
        if !found.is_file() || found.uid() != me {
            return Err(format!("{path} is not a file that belongs to you"));
        }
        if found.mode() & 0o077 != 0 {
            return Err(format!(
                "others can read or change {path}. If nobody has, run: chmod 600 {path}"
            ));
        }
        let mut text = String::new();
        let read = file.take(MAX_FILE_BYTES).read_to_string(&mut text);
        read.map_err(|err| format!("cannot read {path}: {err}"))?;
        // The reason never contains anything from the file.
        let stored = Stored::parse(&text);
        let stored = stored.ok_or_else(|| format!("{path} is damaged. Restore your backup"))?;
        Ok(Some(stored))
    }

    /// Write a new key. It never replaces one, and is never there in part.
    fn create(&self, key: &SigningKey, with_password: bool) -> Result {
        let content = match with_password {
            true => locked(key, &new_password()?)?,
            false => format!("secret {}", hex(key.as_bytes())),
        };
        let content = format!("{HEADER}\npublic {}\n{content}\n", public(key));
        self.create_folder()?;
        let path = self.key();
        let error = |err| format!("cannot write {}: {err}", path.display());
        let temporary = self.0.join(format!("publisher.key.{}", std::process::id()));
        _ = fs::remove_file(&temporary);
        let written = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)
            .and_then(|mut file| {
                file.write_all(content.as_bytes())?;
                file.sync_all()
            })
            // Unlike renaming, this fails if there is one.
            .and_then(|()| fs::hard_link(&temporary, &path));
        _ = fs::remove_file(&temporary);
        written.map_err(error)?;
        File::open(&self.0)
            .and_then(|folder| folder.sync_all())
            .map_err(error)
    }

    fn create_folder(&self) -> Result {
        let created = DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.0);
        created.map_err(|err| format!("cannot create {}: {err}", self.0.display()))
    }

    fn has_backup(&self, public: &str) -> bool {
        fs::read_to_string(self.backup()).is_ok_and(|known| known.trim() == public)
    }

    fn note_backup(&self, public: &str) -> Result {
        write_note(&self.backup(), &format!("{public}\n"))
    }
}

fn write_note(path: &Path, text: &str) -> Result {
    fs::write(path, text).map_err(|err| format!("cannot write {}: {err}", path.display()))
}

/// What the file contains.
struct Stored {
    public: String,
    secret: Secret,
}

enum Secret {
    Open([u8; 32]),
    Locked {
        cost: [u32; 3],
        salt: [u8; 16],
        nonce: [u8; 24],
        secret: Vec<u8>,
    },
}

impl Stored {
    fn parse(text: &str) -> Option<Self> {
        let mut lines = text.lines();
        if lines.next()? != HEADER {
            return None;
        }
        let public = lines.next()?.strip_prefix("public ")?.to_owned();
        frt_package::parse_publisher_key(&public).ok()?;
        let words: Vec<_> = lines.next()?.split(' ').collect();
        let secret = match &words[..] {
            ["secret", secret] => Secret::Open(from_hex(secret)?.try_into().ok()?),
            [
                "locked",
                "argon2id",
                memory,
                rounds,
                lanes,
                salt,
                nonce,
                secret,
            ] => {
                let cost = [memory, rounds, lanes].map(|number| number.parse().ok());
                let [Some(memory), Some(rounds), Some(lanes)] = cost else {
                    return None;
                };
                Secret::Locked {
                    cost: [memory, rounds, lanes],
                    salt: from_hex(salt)?.try_into().ok()?,
                    nonce: from_hex(nonce)?.try_into().ok()?,
                    secret: from_hex(secret)?,
                }
            }
            _ => return None,
        };
        lines.next().is_none().then_some(Self { public, secret })
    }

    /// Asks for the password if there is one.
    fn unlock(&self) -> Result<SigningKey> {
        let secret = match &self.secret {
            Secret::Open(secret) => *secret,
            Secret::Locked {
                cost,
                salt,
                nonce,
                secret,
            } => {
                let password = terminal::secret("Password of the key")?;
                let payload = Payload {
                    msg: secret,
                    aad: self.public.as_bytes(),
                };
                let opened =
                    cipher(&password, *cost, salt)?.decrypt(&XNonce::from(*nonce), payload);
                let opened = opened.map_err(|_| "this is not the password")?;
                opened.try_into().map_err(|_| "the key is damaged")?
            }
        };
        let key = SigningKey::from_bytes(&secret);
        if public(&key) != self.public {
            return Err("the key is damaged. Restore your backup".into());
        }
        Ok(key)
    }
}

fn new_password() -> Result<String> {
    let password = terminal::secret("New password")?;
    if password.is_empty() {
        return Err("the password is empty. Without --password, the key has none".into());
    }
    if terminal::secret("Again")? != password {
        return Err("these are two different passwords".into());
    }
    Ok(password)
}

fn cipher(
    password: &str,
    [memory, rounds, lanes]: [u32; 3],
    salt: &[u8],
) -> Result<XChaCha20Poly1305> {
    // The file could say anything.
    if memory > 1 << 20 || rounds > 100 || lanes > 16 {
        return Err("the key wants too much memory or time for its password".into());
    }
    let params = Params::new(memory, rounds, lanes, Some(32));
    let params = params.map_err(|_| "the key is damaged")?;
    let mut key = [0; 32];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.as_bytes(), salt, &mut key)
        .map_err(|err| format!("cannot use the password: {err}"))?;
    Ok(XChaCha20Poly1305::new(&key.into()))
}

fn locked(key: &SigningKey, password: &str) -> Result<String> {
    let (mut salt, mut nonce) = ([0; 16], [0; 24]);
    for random in [&mut salt[..], &mut nonce[..]] {
        getrandom::fill(random).map_err(|_| "the system has no random numbers")?;
    }
    let public = public(key);
    let payload = Payload {
        msg: key.as_bytes(),
        aad: public.as_bytes(),
    };
    let secret = cipher(password, COST, &salt)?.encrypt(&XNonce::from(nonce), payload);
    let secret = secret.map_err(|_| "cannot encrypt the key")?;
    let [memory, rounds, lanes] = COST;
    Ok(format!(
        "locked argon2id {memory} {rounds} {lanes} {} {} {}",
        hex(&salt),
        hex(&nonce),
        hex(&secret)
    ))
}

fn hex(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        _ = write!(text, "{byte:02x}");
    }
    text
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    let digit = |byte: &u8| char::from(*byte).to_digit(16);
    let digits: Option<Vec<_>> = text.as_bytes().iter().map(digit).collect();
    let (pairs, rest) = digits.as_ref()?.as_chunks::<2>();
    let bytes = pairs.iter().map(|[high, low]| (high * 16 + low) as u8);
    rest.is_empty().then(|| bytes.collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> SigningKey {
        SigningKey::from_bytes(&std::array::from_fn(|no| no as u8 * 7))
    }

    #[test]
    fn the_words_give_the_same_key() {
        let words = words(&key()).unwrap();
        assert_eq!(words.len(), 24);
        assert_eq!(from_words(&words.join(" ")).unwrap(), key());
        // As they were printed, with other letters.
        let lines: Vec<_> = (words.chunks(6).enumerate())
            .map(|(no, line)| format!("{}. {}", no * 6 + 1, line.join(" ").to_uppercase()))
            .collect();
        assert_eq!(from_words(&lines.join("\n")).unwrap(), key());

        // No error shows a word.
        let mut wrong = words.clone();
        wrong[4] = "secrte";
        assert_eq!(
            from_words(&wrong.join(" ")).unwrap_err(),
            "word 5 is not in the list"
        );
        wrong = words.clone();
        wrong.swap(0, 1);
        assert!(from_words(&wrong.join(" ")).unwrap_err().contains("order"));
        let short = from_words(&words[..23].join(" ")).unwrap_err();
        assert_eq!(short, "these are 23 words instead of 24");
    }

    #[test]
    fn only_the_password_opens_a_locked_key() {
        let text = locked(&key(), "correct horse").unwrap();
        let text = format!("{HEADER}\npublic {}\n{text}\n", public(&key()));
        assert!(!text.contains(&hex(key().as_bytes())));
        let Secret::Locked {
            cost,
            salt,
            nonce,
            secret,
        } = Stored::parse(&text).unwrap().secret
        else {
            panic!("{text}");
        };
        let open = |password, aad: &str| {
            let payload = Payload {
                msg: &secret[..],
                aad: aad.as_bytes(),
            };
            let cipher = cipher(password, cost, &salt).unwrap();
            cipher.decrypt(&XNonce::from(nonce), payload).ok()
        };
        let public = public(&key());
        assert_eq!(open("correct horse", &public).unwrap(), key().as_bytes());
        assert_eq!(open("correct horsf", &public), None);
        // Nobody can exchange the public part unnoticed.
        assert_eq!(open("correct horse", "ed25519:00"), None);
        assert!(cipher("a", [u32::MAX, 1, 1], &salt).is_err());
    }

    #[test]
    fn damaged_files_are_refused() {
        let good = format!(
            "{HEADER}\npublic {}\nsecret {}\n",
            public(&key()),
            hex(key().as_bytes())
        );
        assert_eq!(Stored::parse(&good).unwrap().unlock().unwrap(), key());
        for end in 0..good.len() - 1 {
            assert!(Stored::parse(&good[..end]).is_none(), "{end}");
        }
        assert!(Stored::parse(&format!("{good}more\n")).is_none());
        // The two parts do not belong together.
        let other = SigningKey::from_bytes(&[1; 32]);
        let mixed = good.replace(&hex(key().as_bytes()), &hex(other.as_bytes()));
        assert!(Stored::parse(&mixed).unwrap().unlock().is_err());
    }
}
