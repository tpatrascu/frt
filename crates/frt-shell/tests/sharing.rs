//! Our pages about spaces, people and computers, as a screen reader finds them. The broker is a stand-in,
//! so each test says what it knows.

mod reader;
mod setup;

use frt_ipc::handle::{ChannelFd, Handle};
use frt_shell::shell_proto::shell::{Call, Event};
use frt_shell::shell_proto::{
    AppName, Computer, Contact, KeptIn, KeptWhy, MemberInfo, Nameable, NamedBy, Network, Path,
    PersonName, Place, Role, ShellInviteReply, ShellLookReply, ShellPairingReply,
    ShellRemoveComputerReply, SpaceInfo, SpaceName, SpaceStatus, SpaceWay,
};
use reader::{Element, Folder, Reader};
use setup::compositor::Desktop;
use setup::compositor::writer::Other;
use setup::{INVITATION, Known, LONG, Setup, TestPane, paint};

const DB: [u8; 32] = [1; 32];
const SPACE: u64 = 7;
const APP: u64 = 1;
const V: u32 = 47;
const ENTER: u32 = 28;
const A: u32 = 30;
const BACKSPACE: u32 = 14;

fn person(key: u8, text: &str, by: NamedBy) -> PersonName {
    PersonName {
        key: vec![key; 32],
        text: text.into(),
        by,
        same: false,
    }
}

fn space(way: SpaceWay) -> SpaceInfo {
    SpaceInfo {
        database: DB.to_vec(),
        name: SpaceName {
            id: SPACE,
            text: "Project X".into(),
            by: NamedBy::Owner,
        },
        app: "Tasks".into(),
        apps: vec![APP],
        way,
        role: Some(Role::Owner),
        members: 2,
        home: Some(person(1, "Ana", NamedBy::User)),
        is_home: true,
        status: Some(SpaceStatus {
            is_alone: false,
            waiting: 0,
            refused: 0,
            stopped: None,
            contact: None,
        }),
    }
}

fn member(person: PersonName, is_me: bool) -> MemberInfo {
    MemberInfo {
        person,
        role: if is_me { Role::Owner } else { Role::Writer },
        is_me,
        devices: 1,
        is_connected: !is_me,
        last_contact_ms: None,
    }
}

fn known() -> Known {
    Known {
        apps: vec![AppName {
            id: APP,
            text: "Tasks".into(),
            by: NamedBy::User,
        }],
        spaces: vec![space(SpaceWay::Here)],
        members: vec![
            member(person(1, "Ana", NamedBy::Itself), true),
            member(person(2, "Bob", NamedBy::Itself), false),
        ],
        places: vec![Place {
            database: DB.to_vec(),
            name: "tasks".into(),
            app: "Tasks".into(),
        }],
        network: Some(Network {
            announces: false,
            address: None,
        }),
        ..Known::default()
    }
}

/// A window with an app, in which the user has gone from the title of its pane to its space.
struct Pages {
    reader: Reader,
    setup: Setup,
    _pane: TestPane,
    _folder: Folder,
}

impl Pages {
    fn new(name: &str, known: Known) -> Self {
        let folder = Folder::new(name);
        let reader = Reader::new(&folder.0);
        let mut setup = Setup::with(Desktop::with_size((900, 1_400)), known, LONG);
        let pane = setup.pane_of(APP, "Tasks");
        pane.size();
        paint(&pane, 0xffff_00ff);
        let keys = |it: &setup::compositor::Desktop| it.writer.keyboard.is_some();
        setup.desktop.until("a keyboard is wanted", keys);
        setup.desktop.desktop().plug_in("us");
        setup.desktop.desktop().give_keys(1);
        let bus = ChannelFd::from_received(reader.stream().into()).unwrap();
        // SAFETY: it only returns a number.
        let user = unsafe { libc::getuid() };
        setup.tell(Event::ReaderHere { bus, user });
        Self {
            reader,
            setup,
            _pane: pane,
            _folder: folder,
        }
    }

    #[track_caller]
    fn press(&self, text: &str) {
        let button = self.reader.wait("button", text);
        assert!(self.reader.press(&button), "{text}");
    }

    /// The user reads this. Long texts are cut into lines, so it is enough if one begins like this.
    #[track_caller]
    fn read(&self, text: &str) {
        self.reader.until(&format!("nobody says {text:?}"), |it| {
            let all = it.all();
            all.iter().any(|line| line.contains(text)).then_some(())
        });
    }

    #[track_caller]
    fn is_silent(&self, text: &str) {
        let all = self.reader.all();
        assert!(!all.iter().any(|line| line.contains(text)), "{all:#?}");
    }

    fn change(&self, change: impl FnOnce(&mut Known)) {
        change(&mut self.setup.known.lock().unwrap());
        self.setup.tell(Event::StatusChanged);
    }

    /// Wait until the broker has heard this, and forget what was before.
    #[track_caller]
    fn told(&self, call: &Call) {
        let what = format!("the broker does not hear {call:?}");
        self.setup.until_known(&what, |it| it.done.contains(call));
        self.setup.known.lock().unwrap().done.clear();
    }

    fn field(&self, name: &str) -> Element {
        self.reader.wait("entry", name)
    }

    #[track_caller]
    fn until_written(&self, name: &str, text: &str) {
        self.reader.until(&format!("{name} is not {text:?}"), |it| {
            let field = it.wait("entry", name);
            (it.text(&field) == text).then_some(())
        });
    }
}

#[test]
fn the_title_says_what_is_wrong_until_the_user_has_read_it() {
    let pages = Pages::new("title", known());
    pages.reader.wait("button", "Project X, 2 members");
    let status = |waiting, refused, stopped: Option<&str>| {
        let mut it = space(SpaceWay::Here);
        it.status = Some(SpaceStatus {
            is_alone: false,
            waiting,
            refused,
            stopped: stopped.map(Into::into),
            contact: Some(Contact {
                who: person(2, "Bob", NamedBy::User),
                is_me: false,
                is_connected: false,
                at_ms: Some(1_000),
            }),
        });
        vec![it]
    };
    pages.change(|it| it.spaces = status(3, 0, None));
    pages.reader.wait("button", "Project X, 3 only here");
    pages.change(|it| it.spaces = status(3, 1, None));
    pages.press("Attention: Project X, 1 refused");
    pages.read("1 change of yours was refused");
    pages.read("3 changes are only on this computer");
    pages.read("Bob was seen last on 1970-01-01");
    pages.press("I have read this");
    pages.told(&Call::Seen {
        database: DB.to_vec(),
        space: SPACE,
    });
    pages.change(|it| it.spaces = status(0, 0, Some("the disk is full")));
    pages.read("Nothing from others arrives here anymore");
    pages.change(|it| it.spaces = status(0, 0, None));
    pages.read("Everything of yours has arrived");
    pages.setup.no_mistakes();
}

#[test]
fn an_invitation_disappears_when_somebody_has_used_it() {
    let asks = ShellInviteReply::Ask {
        paths: vec![Path {
            from: SpaceName {
                id: 1,
                text: "Diary".into(),
                by: NamedBy::Owner,
            },
            to: SpaceName {
                id: SPACE,
                text: "Project X".into(),
                by: NamedBy::Owner,
            },
            through: known().apps,
            seen_by: vec![],
            more: 0,
        }],
        more: 0,
        may_miss_paths: false,
    };
    let invited = Some(asks);
    let pages = Pages::new("invite", Known { invited, ..known() });
    pages.press("Project X, 2 members");
    pages.press("Invite somebody");
    pages.press("They can read and write");
    let call = |agreed| Call::Invite {
        database: DB.to_vec(),
        space: SPACE,
        role: Role::Writer,
        agreed,
    };
    // First the user hears what else that makes possible.
    pages.read("Whoever joins could see more than this space");
    pages.read("Data from Diary could reach whoever joins");
    pages.is_silent(&INVITATION[..8]);
    pages.told(&call(false));
    pages.press("Invite anyway");
    pages.told(&call(true));
    pages.read(&INVITATION[..8]);
    pages.read("The same as a picture");
    pages.press("Copy it");
    let end = std::time::Instant::now() + LONG;
    let copied = loop {
        let desktop = pages.setup.desktop.desktop();
        let source = desktop.writer.copied.clone();
        if let Some(source) = source {
            break desktop.user.kinds_of(&source);
        }
        drop(desktop);
        assert!(std::time::Instant::now() < end, "nothing was copied");
    };
    assert!(copied.iter().any(|kind| kind == "UTF8_STRING"));
    pages.change(|it| it.is_used = true);
    pages.read("Somebody has used the invitation");
    pages.is_silent(&INVITATION[..8]);
    pages.is_silent("The same as a picture");
    pages.setup.no_mistakes();
}

#[test]
fn a_pasted_invitation_is_looked_at_before_the_user_joins() {
    let pages = Pages::new("join", known());
    pages.press("New tab");
    pages.press("Spaces");
    pages.press("Join with an invitation");
    pages.field("Invitation");
    // A letter has broken it into lines.
    let (one, two) = INVITATION.split_at(60);
    let other = Other::new(&["text/plain;charset=utf-8"], format!("{one}\n{two}\n"));
    pages.setup.desktop.desktop().copied_elsewhere(&other);
    pages.setup.desktop.desktop().strike_with_control(V);
    pages.reader.until("nothing is pasted", |it| {
        let field = it.wait("entry", "Invitation");
        let text = it.text(&field);
        (!text.is_empty() && INVITATION.ends_with(&text)).then_some(())
    });
    let ana = || person(1, "Ana", NamedBy::Itself);
    pages.change(|it| it.looked = Some(ShellLookReply::Asking { owner: ana() }));
    pages.setup.desktop.desktop().strike(ENTER);
    let invitation = INVITATION.to_owned();
    pages.told(&Call::Look {
        invitation: invitation.clone(),
    });
    pages.read("Waiting for the computer of “Ana”");
    pages.change(|it| {
        it.looked = Some(ShellLookReply::Preview {
            name: "Family".into(),
            app: "Tasks".into(),
            owner: ana(),
            members: 4,
            rows: 1,
        });
    });
    pages.read("It is from “Ana”");
    pages.read("The key of this person is 0101 0101 0101 0101");
    pages.read("It has 4 members and 1 entry");
    pages.press("Join");
    pages.told(&Call::Join { invitation });

    // It is on its way now.
    let mut family = space(SpaceWay::Copying { done: 1, total: 4 });
    family.name.text = "Family".into();
    pages.change(|it| it.spaces.push(family.clone()));
    pages.read("25 % is here");
    pages.change(|it| it.spaces[1].way = SpaceWay::WaitingForHome);
    pages.read("The home of the space has to agree");
    let done = pages.setup.known.lock().unwrap().done.clone();
    let stops = |call: &Call| matches!(call, Call::StopLooking { .. });
    assert!(!done.iter().any(stops), "it has forgotten what it joins");
    pages.setup.no_mistakes();
}

#[test]
fn a_space_that_was_taken_away_can_only_go_from_the_list() {
    let pages = Pages::new("taken", known());
    pages.press("New tab");
    pages.press("Spaces");
    pages.press("Project X (Tasks)");
    pages.read("Leave this space");
    pages.change(|it| (it.spaces[0].way, it.members) = (SpaceWay::Removed, vec![]));
    pages.read("Everything of it was deleted here");
    for gone in ["Leave this space", "Who is here", "Invite somebody"] {
        pages.is_silent(gone);
    }
    pages.press("Take it off the list");
    pages.press("Really? Take it off the list");
    pages.told(&Call::Leave {
        database: DB.to_vec(),
        space: SPACE,
    });
    pages.setup.no_mistakes();
}

#[test]
fn an_invitation_that_is_not_used_is_forgotten() {
    let looked = Some(ShellLookReply::Refused);
    let pages = Pages::new("look", Known { looked, ..known() });
    pages.press("New tab");
    pages.press("Spaces");
    pages.press("Join with an invitation");
    assert!(pages.reader.write(&pages.field("Invitation"), "abc"));
    pages.until_written("Invitation", "abc");
    pages.press("Look at it");
    pages.read("It was refused");
    pages.press("Back");
    pages.told(&Call::StopLooking {
        invitation: "abc".into(),
    });
}

/// Anybody can call themselves anything.
#[test]
fn a_name_has_a_mark_until_the_user_has_confirmed_it() {
    let pages = Pages::new("names", known());
    pages.press("Project X, 2 members");
    pages.press("“Bob”");
    pages.read("They call themselves “Bob”");
    pages.press("This is really Bob");
    let bob = Nameable::Person { key: vec![2; 32] };
    pages.told(&Call::SetName {
        what: bob.clone(),
        name: Some("Bob".into()),
    });
    // It goes back to the space.
    pages.change(|it| it.members[1] = member(person(2, "Bob", NamedBy::User), false));
    pages.press("Bob");
    pages.read("You call them Bob");
    pages.press("Forget this name");
    pages.told(&Call::SetName {
        what: bob,
        name: None,
    });
    // If two are called the same, a part of their keys is there too.
    pages.change(|it| {
        for (key, member) in [1_u8, 2].into_iter().zip(&mut it.members) {
            member.person = PersonName {
                same: true,
                ..person(key, "Ana", NamedBy::Itself)
            };
        }
    });
    pages.reader.wait("button", "“Ana” (0202 0202 0202 0202)");
}

#[test]
fn the_user_writes_their_own_name_with_the_keyboard() {
    let pages = Pages::new("me", known());
    pages.press("New tab");
    pages.press("Settings");
    pages.press("Your name");
    pages.field("Your name");
    let strike = |key| pages.setup.desktop.desktop().strike(key);
    strike(A);
    strike(A);
    pages.until_written("Your name", "aa");
    strike(BACKSPACE);
    pages.until_written("Your name", "a");
    // An input method has the same place.
    pages.setup.desktop.desktop().compose(None, Some("安娜"));
    pages.until_written("Your name", "a安娜");
    strike(ENTER);
    pages.told(&Call::SetName {
        what: Nameable::Me,
        name: Some("a安娜".into()),
    });
    pages.setup.no_mistakes();
}

#[test]
fn only_the_old_computer_agrees_and_it_is_asked_twice() {
    let pages = Pages::new("pair", known());
    pages.press("New tab");
    pages.press("Settings");
    pages.press("Your computers");
    let waiting = ShellPairingReply::Waiting {
        code: INVITATION.into(),
    };
    pages.press("This one is new: show a code");
    pages.told(&Call::PairingCode {});
    pages.change(|it| it.pairing = Some(waiting));
    pages.read(&INVITATION[..8]);
    let compare = |is_old| ShellPairingReply::Compare {
        digits: "042137".into(),
        is_old,
    };
    pages.change(|it| it.pairing = Some(compare(false)));
    pages.read("If it shows the same digits, agree there");
    pages.is_silent("The digits are the same");
    pages.is_silent(&INVITATION[..8]);
    pages.change(|it| it.pairing = Some(compare(true)));
    pages.press("The digits are the same");
    pages
        .reader
        .wait("button", "Really? The digits are the same");
    let done = pages.setup.known.lock().unwrap().done.clone();
    assert_eq!(done, [], "once is not enough");
    // Whatever is different now, the user has not agreed to it.
    pages.change(|_| {});
    pages.press("The digits are the same");
    pages.press("Really? The digits are the same");
    pages.told(&Call::AgreeToPair { same: true });
    pages.change(|it| it.pairing = Some(ShellPairingReply::Done { spaces: 2 }));
    pages.read("2 spaces go over");
    pages.press("Back");
    pages.told(&Call::StopPairing {});
}

#[test]
fn a_lost_computer_is_removed_from_all_spaces() {
    let computer = |key: u8, name: Option<&str>, is_here| Computer {
        connection: vec![key; 32],
        name: name.map(Into::into),
        is_here,
        is_connected: false,
        last_contact_ms: None,
        spaces: 2,
    };
    let removed = ShellRemoveComputerReply::Removed {
        spaces: 1,
        kept: [KeptWhy::IsHome, KeptWhy::Failed, KeptWhy::NotHere]
            .map(|why| KeptIn {
                space: space(SpaceWay::Here).name,
                why,
            })
            .to_vec(),
    };
    let pages = Pages::new(
        "computers",
        Known {
            computers: vec![
                computer(1, Some("Desktop"), true),
                computer(2, Some("Laptop"), false),
            ],
            removed: Some(removed),
            ..known()
        },
    );
    pages.press("New tab");
    pages.press("Settings");
    pages.press("Your computers");
    pages.press("Desktop");
    pages.read("It is in 2 spaces");
    pages.is_silent("Remove it");
    pages.press("Back");
    pages.press("Laptop");
    pages.press("Remove it from all spaces");
    pages.press("Really? Remove it from all spaces");
    pages.told(&Call::RemoveComputer {
        connection: vec![2; 32],
    });
    pages.read("It was removed from 1 space");
    pages.read("It is still in Project X, because it decides");
    pages.read("It can still be in Project X, because removing it there did not work");
    pages.read("This computer is not in that space yet");
}

#[test]
fn a_space_and_the_network_are_set_up() {
    let pages = Pages::new("new", known());
    pages.press("New tab");
    pages.press("Settings");
    pages.press("Network");
    pages.press("This computer does not show itself");
    let network = |announces, address: Option<&str>| Call::SetNetwork {
        network: Network {
            announces,
            address: address.map(Into::into),
        },
    };
    pages.told(&network(true, None));
    pages.read("This computer shows itself");
    assert!(
        pages
            .reader
            .write(&pages.field("Address"), "203.0.113.7:4040")
    );
    pages.until_written("Address", "203.0.113.7:4040");
    pages.press("Save it");
    pages.told(&network(true, Some("203.0.113.7:4040")));
    pages.press("Back");
    pages.press("Spaces");
    pages.press("New space");
    // Of the app with this name, and not its tab.
    pages.read("For which app?");
    let line = pages.reader.until("there is no place", |it| {
        let all = it.programs();
        let lists = all.iter().find_map(|at| find_list(it, at))?;
        it.find(&lists, "button", "Tasks")
    });
    assert!(pages.reader.press(&line));
    assert!(
        pages
            .reader
            .write(&pages.field("Name of the space"), "Garden")
    );
    pages.until_written("Name of the space", "Garden");
    pages.press("Create it");
    pages.told(&Call::NewSpace {
        database: DB.to_vec(),
        name: "Garden".into(),
    });
}

/// The lines of our page.
fn find_list(reader: &Reader, below: &Element) -> Option<Element> {
    let mut next = vec![below.clone()];
    while let Some(at) = next.pop() {
        if reader.role(&at) == "list" {
            return Some(at);
        }
        next.extend(reader.children(&at));
    }
    None
}
