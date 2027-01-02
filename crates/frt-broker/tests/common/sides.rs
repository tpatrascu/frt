//! Several computers in one test, each with its own broker, stores and sync service, in their
//! sandboxes. They talk over loopback.

use super::*;
use frt_app_schema::AppSchema;
use frt_broker::Times;
use frt_broker::life::Rules;
use frt_broker::person::Person;
use frt_store::app_schema::store_schema;
use frt_store::own::Identity;
use frt_store::store::{Settings, Store};
use frt_sync::crypto::{ConnectionSecret, DeviceSecret};
use frt_sync::message::{Have, Message};
use std::ffi::OsString;
use std::net::UdpSocket;

pub const SPACE: u64 = 7;

pub fn times() -> Times {
    Times {
        stores: Rules {
            // Longer than a store takes to start on a busy computer. Otherwise, two stores that have
            // to talk can miss each other again and again.
            idle: Duration::from_millis(1_500),
            healthy: Duration::from_millis(100),
            pause: Duration::from_millis(5),
            longest_pause: Duration::from_millis(50),
        },
        // A store with many rows opens slowly without optimization.
        command: Duration::from_secs(20),
        ..Times::default()
    }
}

/// Everything that a broker of one of the two needs.
pub struct Side {
    pub home: Home,
    pub args: Vec<OsString>,
    pub db: [u8; 32],
}

impl Side {
    pub fn paths(&self) -> BrokerPaths {
        BrokerPaths {
            sync_args: self.args.clone(),
            sync_stdio: StdioMode::Piped,
            ..Home::paths()
        }
    }

    pub fn open(&self) -> Broker {
        Broker::open_with(&self.home.0, self.paths(), times(), None).unwrap()
    }

    pub fn folder(&self) -> PathBuf {
        let name = frt_package::format_hex_32(&self.db);
        self.home.0.join("databases").join(name)
    }

    /// Only while no broker is open.
    pub fn identity(&self) -> Identity {
        let (_disk, state) = StateStore::open(&self.home.0).unwrap();
        let person = Person::open(&self.home.0.join("broker"), false).unwrap();
        let seed = state.databases[0].device_seed.0;
        let cert = person.device_cert(&DeviceSecret::from_seed(seed));
        Identity::new(seed, cert).unwrap()
    }

    /// How others call this device.
    pub fn identity_key(&self) -> frt_sync::crypto::DeviceKey {
        self.identity().device()
    }

    pub fn store(&self, settings: Settings) -> Store {
        let schema = store_schema(&AppSchema::parse(SCHEMA).unwrap()).unwrap();
        Store::open(&self.folder(), schema, self.identity(), settings).unwrap()
    }

    /// What it has, straight from its files.
    pub fn have(&self) -> Have {
        let store = self.store(Settings::default());
        let haves = store.last_haves().unwrap();
        let Message::Have(have) = &haves[&SPACE].message else {
            panic!()
        };
        have.clone()
    }

    pub fn connection(&self) -> ConnectionSecret {
        let file = fs::read(self.home.0.join("sync/connection")).unwrap();
        ConnectionSecret::from_seed(file[8..40].try_into().unwrap())
    }
}

/// So many, and which ones have the app.
pub fn homes<const N: usize>(tag: &str, have_app: [bool; N]) -> [Side; N] {
    // All stay taken until all are chosen.
    let sockets = [0; N].map(|_| UdpSocket::bind("127.0.0.1:0").unwrap());
    let ports = sockets.map(|socket| socket.local_addr().unwrap().port());
    let mut sides = std::array::from_fn(|n| {
        let home = Home::new(&format!("{tag}{n}"));
        home.with_app();
        let b = home.open();
        if have_app[n] {
            assert_eq!(install(&b, home.pack("Tasks", 1, &define(), QUERY)), 1);
        }
        // Nobody answers at this address. The option below replaces it.
        let nobody = format!("192.0.2.1:{}", ports[n]).parse().unwrap();
        b.set_network(false, Some(nobody)).unwrap();
        let db = (b.state().unwrap().databases.first()).map_or([0; 32], |db| db.id);
        fs::write(home.0.join("sync/port"), ports[n].to_string()).unwrap();
        Side {
            home,
            args: vec![],
            db,
        }
    });
    let mut args: Vec<OsString> = vec!["--this-computer".into(), "--short-pauses".into()];
    for n in 0..N {
        let key = frt_package::format_hex_32(&sides[n].connection().public().0);
        args.push("--instead".into());
        args.push(format!("{key}=127.0.0.1:{}", ports[n]).into());
    }
    for side in &mut sides {
        side.args = args.clone();
    }
    sides
}

pub fn define() -> String {
    DEFINE.replace("needs = [", "needs = [\"insert tasks(space, id, title)\", ")
}
