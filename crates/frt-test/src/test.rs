//! What a test can let happen.

use std::rc::Rc;
use std::time::Duration;

use frt_app::Schema;
use frt_store::own::Role;
use frt_store::sync::SpaceState;
use frt_sync::decide::Wish;

use crate::choice::Choices;
use crate::conflict::Conflict;
use crate::device::Device;
use crate::rights::OtherApp;
use crate::world::{Database, World};

/// The devices of a test, and everything between them.
pub struct Test {
    world: Rc<World>,
}

impl Test {
    /// For a test without `#[frt::test]`. `schema!` makes the constant `SCHEMA`. The stores get all
    /// queries and statements that this program contains.
    #[track_caller]
    pub fn new(schema: Schema) -> Self {
        let database = Database {
            name: "",
            path: schema.path,
            text: schema.text,
        };
        let choices = Rc::new(Choices::new(None, false, None));
        Self::with(World::new(&database, None, choices, Rc::default()))
    }

    pub(crate) fn with(world: World) -> Self {
        let world = Rc::new(world);
        Self { world }
    }

    /// The device of a person, with an empty space that only this person has. A person has one
    /// device.
    ///
    /// # Panics
    ///
    /// If the store refuses the app, with the reason.
    #[track_caller]
    pub fn device(&mut self, person: &str) -> Device {
        assert!(
            self.world.find(person).is_none(),
            "{person} has a device already"
        );
        let node = self.world.person(person);
        let space = self.world.add_space(person, &[node]);
        Device::new(&self.world, node, space)
    }

    /// Ana and Bob with one space together. Ana's device is the home, unless the test says
    /// `#[frt::test(home = bob)]`. The other one is a writer. Both are connected.
    ///
    /// Calling it again gives both of them another space.
    #[track_caller]
    pub fn two_devices(&mut self, space: &str) -> (Device, Device) {
        let nodes = ["Ana", "Bob"].map(|name| self.world.person(name));
        let space = self.world.add_space(space, &nodes);
        let [ana, bob] = nodes.map(|node| Device::new(&self.world, node, space));
        (ana, bob)
    }

    /// Somebody else joins a space, with an invitation from its home. Everything that is needed for it
    /// has happened when this returns, but nothing else: messages that are on their way still are.
    ///
    /// The device is a new one, unless this person has one already.
    #[track_caller]
    pub fn invite(&mut self, space: u64, person: &str, role: Role) -> Device {
        let node = self.world.person(person);
        self.world.join(space, node, role);
        Device::new(&self.world, node, space)
    }

    /// The home decides that a member has another role.
    #[track_caller]
    pub fn set_role(&mut self, space: u64, device: &Device, role: Role) {
        let person = self.world.person_key(device.node);
        let what = format!(
            "{} is now {}",
            self.world.name(device.node),
            role_name(role)
        );
        (self.world).decide(space, &Wish::SetRole { person, role }, &what);
    }

    /// The home decides that somebody is no longer a member. As soon as the device hears that, it
    /// deletes all rows of the space, also changes that nobody else has yet.
    #[track_caller]
    pub fn remove(&mut self, space: u64, device: &Device) {
        let person = self.world.person_key(device.node);
        let what = format!("{} is removed", self.world.name(device.node));
        (self.world).decide(space, &Wish::RemoveMember { person }, &what);
    }

    /// Another app at the store of this device, with fewer rights. That shows which right it lacks.
    ///
    /// # Panics
    ///
    /// If its needs cannot be read or do not fit the schema.
    #[track_caller]
    pub fn app<A: OtherApp>(&mut self, device: &Device) -> Device {
        let app = self.world.add_app(device.node, A::NAME, A::NEEDS);
        Device {
            app,
            ..device.clone()
        }
    }

    /// The device can reach nobody anymore. Messages that are on their way are lost, and come again
    /// after [`connect`](Self::connect).
    #[track_caller]
    pub fn disconnect(&mut self, device: &Device) {
        self.world.set_connected(device.node, false);
    }

    /// The device can reach all others that are connected.
    #[track_caller]
    pub fn connect(&mut self, device: &Device) {
        self.world.set_connected(device.node, true);
    }

    /// End the store of the device. Its rows stay on the disk.
    #[track_caller]
    pub fn stop(&mut self, device: &Device) {
        self.world.stop(device.node);
    }

    /// Start the store of a device that was [stopped](Self::stop).
    #[track_caller]
    pub fn start(&mut self, device: &Device) {
        self.world.start(device.node);
    }

    /// Let time pass. Messages arrive meanwhile.
    #[track_caller]
    pub fn wait(&mut self, time: Duration) {
        self.world.wait(time);
    }

    /// Let time pass until no message is on its way, no store has work, and none waits for a certain
    /// moment.
    ///
    /// # Panics
    ///
    /// If this never ends. The message says who keeps sending.
    #[track_caller]
    pub fn settle(&mut self) {
        self.world.settle();
    }

    /// The commands of this device that finally did not count, because somebody else was first.
    /// [Settles](Self::settle) before, so that this is known. A command that only waits is not in it.
    #[track_caller]
    pub fn conflicts(&mut self, device: &Device) -> Vec<Conflict> {
        self.world.settle();
        self.world.conflicts(device.node)
    }

    /// How far the space of the device has come. [Settles](Self::settle) before.
    #[track_caller]
    pub fn state(&mut self, device: &Device) -> SpaceState {
        self.world.settle();
        self.world.state(device.node, device.space)
    }

    /// A rule that must hold after every message, and not only at the end. It says so with
    /// `assert!`, and can only read. [`Device`] can be cloned for it:
    ///
    /// ```ignore
    /// let bobs = bob.clone();
    /// t.always(move || assert!(bobs.table(Votes { space }).unwrap().len() <= 1));
    /// ```
    pub fn always(&mut self, rule: impl Fn() + 'static) {
        self.world.add_rule(Rc::new(rule));
    }

    /// All devices of each space have the same rows. [Settles](Self::settle) before.
    ///
    /// # Panics
    ///
    /// If they are different, or if a device is stopped or not connected. Then it cannot have the same
    /// rows.
    #[track_caller]
    pub fn same_everywhere(&mut self) {
        self.world.settle();
        self.world.compare();
    }

    /// Disturb this test only from here on. Before, everything happens as in the simple run, which is
    /// always the first one. Without this call, a test with `#[frt::test]` is disturbed from its
    /// beginning, and one without it never.
    ///
    /// Between two lines, a run lets time pass or not. Messages come later or twice, connections break
    /// for a moment, stores end and start again, and clocks are wrong by up to a day. A device that the
    /// test has disconnected or stopped stays so.
    pub fn shuffle(&mut self) {
        self.world.shuffle();
    }

    pub(crate) fn is_shuffled(&self) -> bool {
        self.world.shuffled.get()
    }

    /// Do not connect everybody at the end of this test to compare their rows.
    pub fn may_end_different(&mut self) {
        self.world.compare_at_end.set(false);
    }

    /// After the function of the test.
    pub(crate) fn finish(&mut self) {
        if self.world.compare_at_end.get() {
            self.world.connect_everybody();
            self.same_everywhere();
        }
    }
}

impl Drop for Test {
    fn drop(&mut self) {
        // They can contain devices, which contain the world.
        self.world.forget_rules();
    }
}

pub(crate) fn role_name(role: Role) -> &'static str {
    match role {
        Role::Owner => "an owner",
        Role::Writer => "a writer",
        Role::Reader => "a reader",
    }
}
