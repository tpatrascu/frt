//! Whether there is a screen reader, and a connection to its bus for the UI service.
//!
//! The UI service cannot connect to anything, and it gets nothing from which it could reach the other
//! programs of the desktop: only the bus on which screen readers talk to the programs that they read.

use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixStream};
use std::thread;
use std::{env, io};

use async_io::Async;
use zbus::MatchRule;
use zbus::blocking::connection::Builder;
use zbus::blocking::{Connection, MessageIterator, Proxy};
use zbus::proxy::MethodFlags;

const NAME: &str = "org.a11y.Bus";
const PATH: &str = "/org/a11y/bus";
const STATUS: &str = "org.a11y.Status";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

/// Looks for screen readers until it is dropped.
pub struct Watch {
    connection: Connection,
}

impl Watch {
    /// `tell` hears the address of the bus of the screen readers, or `None` when the last one is gone. It is
    /// called only when that has changed. `bus` is the address of the session bus, or the usual one.
    pub fn new(
        bus: Option<&str>,
        mut tell: impl FnMut(Option<String>) + Send + 'static,
    ) -> zbus::Result<Self> {
        // The library would connect on a thread of a pool, which then wakes up twice a second forever.
        let stream = match bus {
            Some(address) => connect(address)?,
            None => connect(&usual_bus())?,
        };
        // SAFETY: it only returns a number.
        let user = unsafe { libc::getuid() };
        let stream = Async::new_nonblocking(stream)?;
        let connection = Builder::socket(stream).user_id(user).build()?;
        let rule = MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface(PROPERTIES)?
            .member("PropertiesChanged")?
            .path(PATH)?
            .build();
        // Before the first question, so that no change is missed.
        let changes = MessageIterator::for_match_rule(rule, &connection, None)?;
        let asked = connection.clone();
        let look = move || {
            let mut known = None;
            let mut look = || {
                let now = address(&asked).unwrap_or_default();
                if now != known {
                    known.clone_from(&now);
                    tell(now);
                }
            };
            look();
            // They end with the connection.
            for _ in changes.map_while(Result::ok) {
                look();
            }
        };
        thread::Builder::new()
            .name("frt-readers".into())
            .spawn(look)?;
        Ok(Self { connection })
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        _ = self.connection.clone().close();
    }
}

/// Where the bus of the session is on every desktop with systemd, if nobody says something else.
fn usual_bus() -> String {
    env::var("DBUS_SESSION_BUS_ADDRESS").unwrap_or_else(|_| {
        // SAFETY: it only returns a number.
        let usual = || format!("/run/user/{}", unsafe { libc::getuid() });
        let folder = env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| usual());
        format!("unix:path={folder}/bus")
    })
}

/// The address of the bus, if somebody listens there. Nothing is started for this question.
fn address(connection: &Connection) -> zbus::Result<Option<String>> {
    let is_on = Proxy::new(connection, NAME, PATH, PROPERTIES)?.call_with_flags(
        "Get",
        MethodFlags::NoAutoStart.into(),
        &(STATUS, "IsEnabled"),
    )?;
    let is_on: Option<zbus::zvariant::OwnedValue> = is_on;
    if !is_on.is_some_and(|value| bool::try_from(value).unwrap_or(false)) {
        return Ok(None);
    }
    Proxy::new(connection, NAME, PATH, NAME)?
        .call("GetAddress", &())
        .map(Some)
}

/// The first place in an address like `unix:path=/run/user/1000/at-spi/bus,guid=…` that is on this
/// computer. The connection does not block, because the UI service cannot change that.
pub fn connect(address: &str) -> io::Result<UnixStream> {
    let place = address.split(';').find_map(|one| {
        let mut pairs = one.strip_prefix("unix:")?.split(',');
        pairs.find_map(|pair| match pair.split_once('=')? {
            ("path", path) => Some(SocketAddr::from_pathname(plain(path)?)),
            ("abstract", name) => Some(SocketAddr::from_abstract_name(plain(name)?)),
            _ => None,
        })
    });
    let stream = UnixStream::connect_addr(&place.ok_or(io::ErrorKind::InvalidInput)??)?;
    stream.set_nonblocking(true)?;
    Ok(stream)
}

/// Without the `%2f` for letters that mean something in an address.
fn plain(text: &str) -> Option<String> {
    let mut parts = text.split('%');
    let mut bytes = parts.next()?.as_bytes().to_vec();
    for part in parts {
        bytes.push(u8::from_str_radix(part.get(..2)?, 16).ok()?);
        bytes.extend(&part.as_bytes()[2..]);
    }
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixListener;

    use super::*;

    #[test]
    fn letters_of_an_address_can_be_hidden() {
        assert_eq!(plain("/run/a%2cb%20c").as_deref(), Some("/run/a,b c"));
        for broken in ["%", "a%2", "%zz", "%ff"] {
            assert_eq!(plain(broken), None, "{broken}");
        }
    }

    #[test]
    fn a_bus_is_found_at_a_path_or_a_name() {
        let folder = std::env::temp_dir().join(format!("frt-reader-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("bus");
        let _path = UnixListener::bind(&path).unwrap();
        let address = format!("tcp:host=x;unix:path={},guid=0123", path.display());
        assert!(connect(&address).is_ok());
        std::fs::remove_dir_all(&folder).unwrap();

        let name = format!("frt-reader-{}", std::process::id());
        let _name = UnixListener::bind_addr(&SocketAddr::from_abstract_name(&name).unwrap());
        assert!(connect(&format!("unix:abstract={name}")).is_ok());
        assert!(connect("unix:guid=0123").is_err());
    }
}
