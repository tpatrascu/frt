//! The two secret keys of this computer that belong to no database.
//!
//! - **The person key** says which devices belong to the person, and signs what they decide as an
//!   owner. It leaves this process only for another device of the person, encrypted, after the user has
//!   compared the digits on both, see [`crate::pairing`]. [`Person`] has one function for each thing that it can
//!   sign, and none that signs bytes of somebody else. So a store that was taken over can at most
//!   ask for one of these things, and what is asked for has a name.
//! - **The connection key** is only for the sync service, which faces the network. The broker makes
//!   it and otherwise knows only its public half.
//!
//! Both are in files of their own with this content:
//!
//! ```text
//! 0    8   which key it is
//! 8    32  seed
//! 40   32  BLAKE3 of the 40 bytes before
//! ```

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

use frt_box::SpaceList;
use frt_ipc::Secret32;
use frt_sync::crypto::{
    ConnectionKey, ConnectionSecret, CryptoError, DeviceKey, DeviceSecret, EpochKey, PersonKey,
    PersonSecret, SpaceTag, X25519Public, random_bytes,
};
use frt_sync::decide::Wish;
use frt_sync::envelope::EpochKeyPackage;
use frt_sync::governance::{GovOp, SignedGovOp};
use frt_sync::identity::DeviceCert;
use frt_sync::message::{LeaveRequest, RemovedNotice};
use frt_sync::names::{Name, PersonCard};
use frt_sync::pairing::{OldDevice, PairingError, PairingMessage};
use frt_sync::server::Server;

use crate::mailbox::{self, WrongCode};
use crate::state::BROKER_FILE_MODE;

const PERSON: &[u8; 8] = b"FRTPERS\0";
const CONNECTION: &[u8; 8] = b"FRTCONN\0";
const KEY_FILE_BYTES: usize = 8 + 32 + 32;

/// Signs for the person who uses this computer.
#[derive(Debug)]
pub struct Person(PersonSecret);

impl Person {
    /// Read the key from `<dir>/person`. Only with `create`, a missing one is made. Without it, a
    /// new key would silently be another person, to whom none of the databases belong.
    pub fn open(dir: &Path, create: bool) -> io::Result<Self> {
        let seed = key_file(dir, "person", PERSON, create)?;
        Ok(Self(PersonSecret::from_seed(seed.0)))
    }

    /// This computer belongs to the person with this key from now on, and the key from before is gone.
    /// Only for a computer that has no spaces yet.
    pub(crate) fn replace(dir: &Path, seed: &[u8; 32]) -> io::Result<Self> {
        write_key_file(dir, "person", PERSON, seed)?;
        Self::open(dir, false)
    }

    /// Give the key to another device of the person. `talk` refuses this unless it has shown the digits
    /// here, and the caller does it only after the user has agreed.
    pub(crate) fn give(
        &self,
        talk: &mut OldDevice,
        card: Option<&PersonCard>,
        device_name: Option<&Name>,
    ) -> Result<PairingMessage, PairingError> {
        talk.agreed(&self.0, card, device_name)
    }

    pub fn key(&self) -> PersonKey {
        self.0.public()
    }

    /// Say that a database of this computer is a device of the person. The same device always gets
    /// the same certificate.
    pub fn device_cert(&self, device: &DeviceSecret) -> DeviceCert {
        DeviceCert::for_device(&self.0, device)
    }

    /// Decide something about the members or devices of a space. It counts only as the change with
    /// this number of this device.
    pub fn decide(&self, space: u64, device: DeviceKey, number: u64, op: GovOp) -> SignedGovOp {
        SignedGovOp::sign(space, &self.0, device, number, op)
    }

    /// Say what this person wants to be called.
    pub fn card(&self, name: Name, number: u64) -> PersonCard {
        PersonCard::sign(&self.0, name, number)
    }

    /// Tell a device that this person has removed it from a space.
    pub fn removed(&self, space: u64, device: DeviceKey) -> RemovedNotice {
        RemovedNotice::sign(&self.0, space, device)
    }

    /// Ask somebody else to remove this device from a space. This can never be taken back.
    pub fn leave(&self, space: u64, device: DeviceKey) -> LeaveRequest {
        LeaveRequest::sign(&self.0, space, device)
    }

    /// Say which server a space with these owners uses, from the code that the server shows.
    pub fn server(&self, code: &str, owners: &[PersonKey]) -> Result<Server, WrongCode> {
        let seeds = [random_bytes(), random_bytes()].map(|seed| seed.map_err(|_| WrongCode::NoKey));
        let [account, signer] = seeds;
        mailbox::enter(self.0.public(), owners, code, account?, signer?)
    }

    /// Let exactly these owners sign for the server of a space. `None` if this person cannot do that.
    pub fn signers(&self, server: &Server, replaces: bool, owners: &[PersonKey]) -> Option<Wish> {
        let next = match replaces {
            true => Some(random_bytes().ok()?),
            false => None,
        };
        mailbox::change_signers(&self.0, server, next, owners)
    }

    /// Say who may use the mailbox of a space. `None` if this person cannot do that.
    pub fn mailbox_list(
        &self,
        server: &Server,
        tag: SpaceTag,
        replaces: Option<SpaceTag>,
        connections: &[ConnectionKey],
        adds_only: bool,
        number: u64,
    ) -> Option<SpaceList> {
        mailbox::sign_list(
            &self.0,
            server,
            tag,
            replaces,
            connections,
            adds_only,
            number,
        )
    }

    /// Give the key of an epoch to a device, which alone can open the package.
    pub fn key_package(
        &self,
        space: u64,
        epoch: u64,
        key: &EpochKey,
        device: DeviceKey,
        x25519: X25519Public,
    ) -> Result<EpochKeyPackage, CryptoError> {
        EpochKeyPackage::seal(space, epoch, key, &self.0, device, x25519)
    }
}

/// Make sure that `<dir>/connection` exists, and return whom others see. If it is lost, a new one
/// does no harm: each device signs a certificate for the current one.
pub(crate) fn connection_key(dir: &Path) -> io::Result<ConnectionKey> {
    let seed = key_file(dir, "connection", CONNECTION, true)?;
    Ok(ConnectionSecret::from_seed(seed.0).public())
}

fn key_file(dir: &Path, name: &str, kind: &[u8; 8], create: bool) -> io::Result<Secret32> {
    let path = dir.join(name);
    let error = |text: &str| io::Error::other(format!("{}: {text}", path.display()));
    let file = OpenOptions::new()
        .read(true)
        // Without O_NONBLOCK, a pipe with this name would stop the broker here.
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&path);
    let file = match file {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound && create => {
            return new_key_file(dir, name, kind);
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(error("missing, but there are databases that need it"));
        }
        Err(err) => return Err(error(&err.to_string())),
    };
    if !file.metadata()?.is_file() {
        return Err(error("not a file"));
    }
    file.set_permissions(fs::Permissions::from_mode(BROKER_FILE_MODE))?;
    let mut bytes = Vec::with_capacity(KEY_FILE_BYTES + 1);
    (file.take(KEY_FILE_BYTES as u64 + 1)).read_to_end(&mut bytes)?;
    let content = (bytes.len() == KEY_FILE_BYTES)
        .then(|| bytes.split_at(KEY_FILE_BYTES - 32))
        .filter(|(content, hash)| blake3::hash(content).as_bytes() == hash)
        .and_then(|(content, _)| content.strip_prefix(kind));
    let seed = content.and_then(|seed| seed.try_into().ok());
    // It stays as it is, because somebody may still be able to repair it.
    seed.map(Secret32).ok_or_else(|| error("damaged"))
}

fn new_key_file(dir: &Path, name: &str, kind: &[u8; 8]) -> io::Result<Secret32> {
    let mut seed = Secret32([0; 32]);
    getrandom::fill(&mut seed.0).map_err(|err| io::Error::other(err.to_string()))?;
    write_key_file(dir, name, kind, &seed.0)?;
    Ok(seed)
}

/// After a crash, there is either what was there before or a complete key.
fn write_key_file(dir: &Path, name: &str, kind: &[u8; 8], seed: &[u8; 32]) -> io::Result<()> {
    let mut bytes = [&kind[..], seed].concat();
    bytes.extend_from_slice(blake3::hash(&bytes).as_bytes());
    let new = dir.join(format!("{name}.new"));
    // Left over from a crash. Nobody has used what is in it.
    match fs::remove_file(&new) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
        _ => {}
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(BROKER_FILE_MODE)
        .open(&new)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    fs::rename(&new, dir.join(name))?;
    File::open(dir)?.sync_all()
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;
    use std::process::Command;

    use frt_sync::governance::Role;

    use super::*;

    struct Dir(PathBuf);

    impl Dir {
        fn new(tag: &str) -> Self {
            let name = format!("frt-person-{tag}-{}", std::process::id());
            let path = std::env::temp_dir().join(name);
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn mode(&self, name: &str) -> u32 {
            let metadata = fs::symlink_metadata(self.0.join(name)).unwrap();
            metadata.permissions().mode() & 0o777
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_person_stays_the_same_and_is_never_replaced() {
        let dir = Dir::new("same");
        assert!(Person::open(&dir.0, false).is_err());
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0);
        // A crash came before the rename.
        fs::write(dir.0.join("person.new"), b"half").unwrap();
        let person = Person::open(&dir.0, true).unwrap().key();
        assert_eq!(dir.mode("person"), 0o600);
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
        for create in [true, false] {
            assert_eq!(Person::open(&dir.0, create).unwrap().key(), person);
        }
        // A backup can have changed that.
        let path = dir.0.join("person");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(Person::open(&dir.0, false).unwrap().key(), person);
        assert_eq!(dir.mode("person"), 0o600);
        // Somebody else, with a key of their own.
        let other = Dir::new("other");
        assert_ne!(Person::open(&other.0, true).unwrap().key(), person);
    }

    #[test]
    fn another_device_gives_a_computer_its_person() {
        let dir = Dir::new("replaced");
        let before = Person::open(&dir.0, true).unwrap().key();
        let given = PersonSecret::from_seed([6; 32]);
        let now = Person::replace(&dir.0, &given.to_seed()).unwrap().key();
        assert_eq!(now, given.public());
        assert_ne!(now, before);
        assert_eq!(Person::open(&dir.0, false).unwrap().key(), now);
        assert_eq!(dir.mode("person"), 0o600);
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
    }

    #[test]
    fn a_damaged_key_is_refused_and_kept() {
        let dir = Dir::new("damaged");
        Person::open(&dir.0, true).unwrap();
        connection_key(&dir.0).unwrap();
        let path = dir.0.join("person");
        let good = fs::read(&path).unwrap();
        let mut damaged: Vec<Vec<u8>> = (0..good.len()).map(|len| good[..len].to_vec()).collect();
        damaged.extend((0..good.len() * 8).map(|bit| {
            let mut bytes = good.clone();
            bytes[bit / 8] ^= 1 << (bit % 8);
            bytes
        }));
        damaged.push([&good[..], &[0]].concat());
        // The other key is complete, but it is not a person.
        damaged.push(fs::read(dir.0.join("connection")).unwrap());
        for bytes in damaged {
            fs::write(&path, &bytes).unwrap();
            assert!(Person::open(&dir.0, true).is_err(), "{bytes:?}");
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
        fs::write(&path, &good).unwrap();
        Person::open(&dir.0, false).unwrap();
    }

    #[test]
    fn only_a_file_is_a_key() {
        let dir = Dir::new("kind");
        let real = Dir::new("real");
        Person::open(&real.0, true).unwrap();
        let path = dir.0.join("person");
        symlink(real.0.join("person"), &path).unwrap();
        assert!(Person::open(&dir.0, true).is_err());
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(Person::open(&dir.0, true).is_err());
        fs::remove_dir(&path).unwrap();
        assert!(
            Command::new("mkfifo")
                .arg(&path)
                .status()
                .unwrap()
                .success()
        );
        assert!(Person::open(&dir.0, true).is_err());
    }

    #[test]
    fn a_lost_connection_key_is_replaced() {
        let dir = Dir::new("connection");
        let first = connection_key(&dir.0).unwrap();
        assert_eq!(connection_key(&dir.0).unwrap(), first);
        assert_eq!(dir.mode("connection"), 0o600);
        fs::remove_file(dir.0.join("connection")).unwrap();
        assert_ne!(connection_key(&dir.0).unwrap(), first);
    }

    #[test]
    fn a_person_signs_certificates_decisions_and_key_packages() {
        let dir = Dir::new("signs");
        let person = Person::open(&dir.0, true).unwrap();
        let (mine, eva) = (
            DeviceSecret::from_seed([2; 32]),
            DeviceSecret::from_seed([3; 32]),
        );
        let cert = person.device_cert(&mine);
        cert.verify().unwrap();
        assert_eq!((cert.person, cert.device), (person.key(), mine.public()));
        assert_eq!(person.device_cert(&mine), cert);

        let add = GovOp::AddMember {
            person: PersonKey([7; 32]),
            role: Role::Reader,
        };
        let decision = person.decide(9, mine.public(), 4, add);
        decision.verify().unwrap();
        assert_eq!(decision.author, person.key());
        // It cannot be used again somewhere else.
        let elsewhere: [fn(&mut SignedGovOp); 3] = [
            |decision| decision.space = 8,
            |decision| decision.device = DeviceKey([1; 32]),
            |decision| decision.device_number = 5,
        ];
        for change in elsewhere {
            let mut changed = decision.clone();
            change(&mut changed);
            assert!(changed.verify().is_err(), "{changed:?}");
        }

        let mut notice = person.removed(9, eva.public());
        notice.verify().unwrap();
        assert_eq!((notice.by, notice.device), (person.key(), eva.public()));
        notice.space = 8;
        assert!(notice.verify().is_err());

        let key = EpochKey::from_bytes([5; 32]);
        let package = person.key_package(9, 2, &key, eva.public(), eva.x25519_public());
        let package = package.unwrap();
        assert_eq!(package.open(&eva).unwrap(), key);
        assert!(package.open(&mine).is_err());
    }
}
