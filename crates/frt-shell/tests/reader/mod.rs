//! A screen reader, as far as a test needs one: it asks for elements on a bus of its own. Nothing of the
//! user's desktop is touched.
#![allow(dead_code)]

use std::io::{BufRead, BufReader};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use zbus::blocking::connection::Builder;
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::OwnedObjectPath;

const LONG: Duration = Duration::from_secs(10);

/// A program that ends with the test, and all that it has started.
pub struct Running(pub Child);

impl Drop for Running {
    fn drop(&mut self) {
        // SAFETY: it only sends a signal, to a group of our own whose first process we have not collected.
        unsafe { libc::kill(-(self.0.id() as i32), libc::SIGKILL) };
        _ = self.0.wait();
    }
}

/// Start a bus for screen readers with this name. The programs that it starts cannot find the real desktop.
fn bus(path: &Path) -> (Running, String) {
    let address = format!("unix:path={}", path.display());
    let mut bus = Command::new("dbus-daemon")
        .arg("--config-file=/usr/share/defaults/at-spi2/accessibility.conf")
        .args(["--nofork", "--print-address=1"])
        .arg(format!("--address={address}"))
        .process_group(0)
        .env("GSETTINGS_BACKEND", "memory")
        .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent")
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .env("AT_SPI_BUS_ADDRESS", address)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut address = String::new();
    let out = bus.stdout.take().unwrap();
    BufReader::new(out).read_line(&mut address).unwrap();
    (Running(bus), address.trim().to_owned())
}

pub struct Reader {
    _bus: Option<Running>,
    pub address: String,
    connection: Connection,
}

/// An element: who has it, and its number there.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Element(pub String, pub OwnedObjectPath);

const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const REGISTRY: &str = "org.a11y.atspi.Registry";
/// As the protocol numbers them.
const ROLES: [(u32, &str); 14] = [
    (2, "alert"),
    (7, "check box"),
    (23, "frame"),
    (29, "label"),
    (31, "list"),
    (32, "list item"),
    (37, "page tab"),
    (38, "page tab list"),
    (39, "panel"),
    (40, "password text"),
    (43, "button"),
    (75, "application"),
    (79, "entry"),
    (83, "heading"),
];
const ROOT: &str = "/org/a11y/atspi/accessible/root";

impl Reader {
    pub fn new(folder: &Path) -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let name = format!("bus-{}", COUNT.fetch_add(1, Ordering::Relaxed));
        let (bus, address) = bus(&folder.join(name));
        Self {
            _bus: Some(bus),
            ..Self::at(&address)
        }
    }

    pub fn at(address: &str) -> Self {
        let connection = Builder::address(address).unwrap().build().unwrap();
        Self {
            _bus: None,
            address: address.into(),
            connection,
        }
    }

    /// A connection for somebody else.
    pub fn stream(&self) -> UnixStream {
        let path = self.address.split_once("path=").unwrap().1;
        let stream = UnixStream::connect(path.split(',').next().unwrap()).unwrap();
        stream.set_nonblocking(true).unwrap();
        stream
    }

    fn proxy(&self, of: &Element, interface: &'static str) -> Proxy<'static> {
        zbus::blocking::proxy::Builder::new(&self.connection)
            .destination(of.0.clone())
            .unwrap()
            .path(of.1.clone())
            .unwrap()
            .interface(interface)
            .unwrap()
            .cache_properties(zbus::proxy::CacheProperties::No)
            .build()
            .unwrap()
    }

    /// Programs that show something.
    pub fn programs(&self) -> Vec<Element> {
        let desktop = Element(REGISTRY.into(), ROOT.try_into().unwrap());
        self.children(&desktop)
    }

    /// Elements may vanish while we ask, so there are no errors, only nothing.
    pub fn children(&self, of: &Element) -> Vec<Element> {
        let found = self.proxy(of, ACCESSIBLE).call("GetChildren", &());
        let found: Vec<(String, OwnedObjectPath)> = found.unwrap_or_default();
        found
            .into_iter()
            .map(|(who, at)| Element(who, at))
            .collect()
    }

    pub fn name(&self, of: &Element) -> String {
        let name = self.proxy(of, ACCESSIBLE).get_property("Name");
        name.unwrap_or_default()
    }

    pub fn description(&self, of: &Element) -> String {
        let text = self.proxy(of, ACCESSIBLE).get_property("Description");
        text.unwrap_or_default()
    }

    pub fn role(&self, of: &Element) -> String {
        let role = self.proxy(of, ACCESSIBLE).call("GetRole", &());
        let role: u32 = role.unwrap_or_default();
        let known = ROLES.iter().find(|(number, _)| *number == role);
        known.map_or(role.to_string(), |(_, name)| (*name).into())
    }

    /// Bits: 4 is checked, 8 is enabled, 12 is focused, 23 is selected.
    pub fn has_state(&self, of: &Element, bit: u32) -> bool {
        let states: Vec<u32> = self
            .proxy(of, ACCESSIBLE)
            .call("GetState", &())
            .unwrap_or_default();
        let word = states.get(bit as usize / 32).copied().unwrap_or(0);
        word & 1 << (bit % 32) != 0
    }

    pub fn press(&self, element: &Element) -> bool {
        let done = self
            .proxy(element, "org.a11y.atspi.Action")
            .call("DoAction", &(0_i32));
        done.unwrap_or(false)
    }

    pub fn component(&self, element: &Element, method: &str) -> bool {
        let component = self.proxy(element, "org.a11y.atspi.Component");
        let done = match method {
            // Anywhere.
            "ScrollTo" => component.call(method, &(6_u32)),
            _ => component.call(method, &()),
        };
        done.unwrap_or(false)
    }

    /// In the window: x, y, width, height.
    pub fn place(&self, element: &Element) -> (i32, i32, i32, i32) {
        let component = self.proxy(element, "org.a11y.atspi.Component");
        component.call("GetExtents", &(1_u32)).unwrap_or_default()
    }

    pub fn text(&self, element: &Element) -> String {
        let text = self.proxy(element, "org.a11y.atspi.Text");
        text.call("GetText", &(0_i32, -1_i32)).unwrap_or_default()
    }

    pub fn write(&self, element: &Element, text: &str) -> bool {
        let field = self.proxy(element, "org.a11y.atspi.EditableText");
        field.call("SetTextContents", &(text)).unwrap_or(false)
    }

    /// The first element with this role and name below the other one, or this one itself.
    pub fn find(&self, below: &Element, role: &str, name: &str) -> Option<Element> {
        let mut next = vec![below.clone()];
        while let Some(at) = next.pop() {
            if self.name(&at) == name && self.role(&at) == role {
                return Some(at);
            }
            let mut children = self.children(&at);
            children.reverse();
            next.extend(children);
        }
        None
    }

    #[track_caller]
    pub fn until<T>(&self, what: &str, mut find: impl FnMut(&Self) -> Option<T>) -> T {
        let end = Instant::now() + LONG;
        loop {
            if let Some(found) = find(self) {
                return found;
            }
            assert!(Instant::now() < end, "{what}: {:#?}", self.all());
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Wait until one of our windows has this element.
    #[track_caller]
    pub fn wait(&self, role: &str, name: &str) -> Element {
        self.until(&format!("there is no {role} {name:?}"), |it| {
            it.programs().iter().find_map(|at| it.find(at, role, name))
        })
    }

    /// Everything that can be heard, for a message.
    pub fn all(&self) -> Vec<String> {
        let mut next: Vec<_> = self.programs().into_iter().map(|it| (0, it)).collect();
        let mut all = Vec::new();
        while let Some((depth, at)) = next.pop() {
            if all.len() == 200 {
                break;
            }
            let (role, name) = (self.role(&at), self.name(&at));
            all.push(format!("{}{role}: {name}", "  ".repeat(depth)));
            let children = self.children(&at).into_iter().rev();
            next.extend(children.map(|child| (depth + 1, child)));
        }
        all
    }
}

/// A folder that is gone afterwards. The tests with one take turns, as a program has one connection to screen
/// readers.
pub struct Folder(
    pub std::path::PathBuf,
    #[expect(dead_code)] MutexGuard<'static, ()>,
);

static TURN: Mutex<()> = Mutex::new(());

impl Folder {
    pub fn new(name: &str) -> Self {
        let turn = TURN.lock().unwrap_or_else(|lost| lost.into_inner());
        let name = format!("frt-reader-{name}-{}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&folder).unwrap();
        Self(folder, turn)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        _ = std::fs::remove_dir_all(&self.0);
    }
}
