//! Our pages about spaces, people and computers: what is here, inviting, joining, names, and pairing.
//!
//! The broker knows everything, and these pages only ask it. Each page has a number for its visit, so
//! an answer that comes too late does not appear on another one.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::ask::Question;
use crate::carry;
use crate::chrome::{Look, clean, clean_text};
use crate::field::{Field, Pressed};
use crate::keys::Key;
use crate::layout::{PaneNo, Place as At};
use crate::prompt::{key_text, path_text, person_name, space_name};
use crate::qr::Qr;
use crate::service::{Page, Service};
use crate::settings::{Act, Lines, View};
use crate::shell_proto::shell::{Call, Reply};
use crate::shell_proto::{
    Computer, MemberInfo, Nameable, NamedBy, Network, Place, Role, ShellAgreeToPairReply,
    ShellInviteReply, ShellJoinReply, ShellLeaveReply, ShellLookReply, ShellNewSpaceReply,
    ShellPairWithReply, ShellPairingCodeReply, ShellPairingReply, ShellRemoveComputerReply,
    ShellSetNameReply, ShellSetNetworkReply, SpaceInfo, SpaceWay,
};
use crate::words::{
    count, digits_text, long, member_note, percent, removed_text, role_text, short, time_text,
    way_text,
};

/// The database, and the number in it.
pub(crate) type SpaceKey = ([u8; 32], u64);

/// A name is longer than this only if somebody makes a joke.
const NAME: usize = 64;
/// More than any invitation or code.
const LINK: usize = 8_000;

/// What gets a name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum What {
    Me,
    /// And the space in which the user has seen this person.
    Person([u8; 32], SpaceKey),
    Space(SpaceKey),
    Computer([u8; 32]),
}

/// What a line of these pages does.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Do {
    /// Write here.
    Field,
    Create,
    Seen,
    Leave,
    Invite {
        role: Role,
        agreed: bool,
    },
    Copy(String),
    Look,
    Join,
    SaveName,
    /// The user agrees that this is the name of somebody.
    Confirm(String),
    ForgetName,
    RemoveComputer,
    ShowCode,
    PairWith,
    Agree(bool),
    Announce(bool),
    SaveNetwork,
}

impl Do {
    /// What cannot be undone has to be said twice.
    fn is_final(&self) -> bool {
        matches!(self, Self::Leave | Self::RemoveComputer | Self::Agree(true))
    }
}

/// What the broker has said, for all pages.
#[derive(Default)]
pub(crate) struct Shared {
    pub spaces: Option<Vec<SpaceInfo>>,
    pub places: Option<Vec<Place>>,
    pub computers: Option<Vec<Computer>>,
    pub me: Option<String>,
    pub network: Option<Network>,
    pub pairing: Option<ShellPairingReply>,
    /// The next answer with all spaces is on its way.
    pub asks: bool,
}

impl Shared {
    pub fn space(&self, key: SpaceKey) -> Option<&SpaceInfo> {
        let mut spaces = self.spaces.iter().flatten();
        spaces.find(|space| key_of(space) == Some(key))
    }

    /// Those that an app may see.
    fn of_app(&self, app: u64) -> Vec<&SpaceInfo> {
        let spaces = self.spaces.iter().flatten();
        spaces.filter(|space| space.apps.contains(&app)).collect()
    }

    /// For the title of a pane: something about all spaces of its app, in a few words, and whether the
    /// user has to know it.
    pub fn title(&self, app: u64) -> (String, bool) {
        let spaces = self.of_app(app);
        let is_bad = spaces.iter().any(|space| crate::words::is_bad(space));
        let text = match spaces[..] {
            [] => String::new(),
            [space] => format!("{}, {}", space_name(&space.name), short(space)),
            _ => {
                let worst = spaces.iter().find(|space| crate::words::is_bad(space));
                let waiting = spaces.iter().filter_map(|space| space.status.as_ref());
                let waiting: u64 = waiting.map(|status| status.waiting).sum();
                let all = format!("{} spaces", spaces.len());
                match worst {
                    Some(space) => format!("{all}, {}: {}", space_name(&space.name), short(space)),
                    None if waiting > 0 => format!("{all}, {waiting} only here"),
                    None => all,
                }
            }
        };
        (text, is_bad)
    }
}

/// What a page knows besides that, until the user goes to another one.
#[derive(Default)]
pub(crate) struct Visit {
    pub number: u64,
    pub field: Option<Field>,
    /// The broker has not answered yet.
    pub is_busy: bool,
    /// The user has pressed this once.
    pub sure: Option<Do>,
    pub members: Option<Vec<MemberInfo>>,
    /// What somebody new may do.
    role: Option<Role>,
    invited: Option<ShellInviteReply>,
    looked: Option<ShellLookReply>,
    /// What has come of it, if that is no mistake.
    done: Vec<String>,
    picture: Option<(String, Option<Arc<Qr>>)>,
}

fn key_of(space: &SpaceInfo) -> Option<SpaceKey> {
    Some((space.database.as_slice().try_into().ok()?, space.name.id))
}

fn now_ms() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |now| now.as_millis() as u64)
}

impl View {
    /// What it is about, for the title. `None` for the other pages.
    pub(crate) fn shared_name(self) -> Option<&'static str> {
        Some(match self {
            Self::Spaces | Self::Space(_) => "Spaces",
            Self::NewSpace | Self::NewSpaceIn(_) => "New space",
            Self::Invite(_) => "Invite",
            Self::Join => "Join a space",
            Self::Name(_) => "Names",
            Self::Computers | Self::Computer(_) => "Your computers",
            Self::PairWith | Self::Pair => "Another computer",
            Self::Network => "Network",
            Self::Start | Self::Settings | Self::App(_) | Self::Paths => return None,
        })
    }

    fn back(self) -> Self {
        match self {
            Self::Space(_) | Self::NewSpace | Self::Join => Self::Spaces,
            Self::NewSpaceIn(_) => Self::NewSpace,
            Self::Invite(space) => Self::Space(space),
            Self::Name(What::Me) => Self::Settings,
            Self::Name(What::Person(_, space) | What::Space(space)) => Self::Space(space),
            Self::Name(What::Computer(key)) => Self::Computer(key),
            Self::Computer(_) | Self::PairWith | Self::Pair => Self::Computers,
            _ => Self::Settings,
        }
    }

    /// What the user writes there.
    fn field(self, shared: &Shared) -> Option<Field> {
        let named = |name: Option<&str>| Some(Field::new(name.unwrap_or_default(), NAME));
        match self {
            Self::NewSpaceIn(_) | Self::Name(What::Person(..)) => named(None),
            Self::Name(What::Me) => named(shared.me.as_deref()),
            Self::Name(What::Space(space)) => {
                named(shared.space(space).map(|space| &*space.name.text))
            }
            Self::Name(What::Computer(key)) => {
                let computer = shared.computer(key);
                named(computer.and_then(|computer| computer.name.as_deref()))
            }
            Self::Join | Self::PairWith => Some(Field::new("", LINK)),
            Self::Network => {
                let network = shared.network.as_ref();
                named(network.and_then(|network| network.address.as_deref()))
            }
            _ => None,
        }
    }
}

impl Shared {
    fn computer(&self, key: [u8; 32]) -> Option<&Computer> {
        let mut computers = self.computers.iter().flatten();
        computers.find(|computer| computer.connection == key)
    }
}

fn computer_name(computer: &Computer) -> String {
    match &computer.name {
        Some(name) => clean(name),
        None => format!("Computer {}", key_text(&computer.connection)),
    }
}

impl Service {
    // --- Going to a page, and leaving it

    /// The page begins. What was there before has ended already.
    pub(crate) fn begin_visit(&mut self, pane: PaneNo) {
        self.visits += 1;
        if let Some(page) = self.pages.get_mut(&pane) {
            page.visit = Visit {
                number: self.visits,
                field: page.view.field(&self.shared),
                ..Visit::default()
            };
        }
    }

    /// The user does not see this page anymore, so what it has begun ends.
    pub(crate) fn end_visit(&mut self, pane: PaneNo) {
        let Some(page) = self.pages.get(&pane) else {
            return;
        };
        match page.view {
            View::Join if page.visit.looked.is_some() => {
                if let Some(field) = &page.visit.field {
                    let invitation = field.text().to_owned();
                    self.broker.tell(Call::StopLooking { invitation });
                }
            }
            // Once the user has agreed, it finishes without the page.
            View::Pair if !matches!(self.shared.pairing, Some(ShellPairingReply::Giving)) => {
                self.broker.tell(Call::StopPairing {});
                self.shared.pairing = None;
            }
            _ => {}
        }
    }

    /// Everything that this page shows.
    pub(crate) fn read_shared(&mut self, pane: PaneNo) {
        self.read_spaces();
        let Some(page) = self.pages.get(&pane) else {
            return;
        };
        let (view, number) = (page.view, page.visit.number);
        let asks = |call| Question::Call(pane, number, call);
        match view {
            View::Space((database, space)) | View::Name(What::Person(_, (database, space))) => {
                self.broker.ask(Question::Members {
                    pane,
                    visit: number,
                    database: database.to_vec(),
                    space,
                });
            }
            View::Settings | View::Name(What::Me) => self.broker.ask(asks(Call::Me {})),
            View::NewSpace | View::NewSpaceIn(_) => self.broker.ask(Question::Places),
            View::Computers | View::Computer(_) => {
                self.broker.ask(Question::Computers);
                self.broker.ask(asks(Call::Pairing {}));
            }
            View::Pair => self.broker.ask(asks(Call::Pairing {})),
            View::Network => self.broker.ask(asks(Call::Network {})),
            View::Invite(_) => {
                if let Some(ShellInviteReply::Invited { text, .. }) = &page.visit.invited {
                    let invitation = text.clone();
                    self.broker.ask(asks(Call::IsUsed { invitation }));
                }
            }
            View::Join => {
                // The same question says what has come since.
                if let Some(ShellLookReply::Asking { .. }) = page.visit.looked
                    && let Some(field) = &page.visit.field
                {
                    let invitation = field.text().to_owned();
                    self.broker.ask(asks(Call::Look { invitation }));
                }
            }
            _ => {}
        }
    }

    pub(crate) fn read_spaces(&mut self) {
        if !std::mem::replace(&mut self.shared.asks, true) {
            self.broker.ask(Question::Spaces);
        }
    }

    /// From the title of a pane to everything about its spaces.
    pub(crate) fn open_status(&mut self, pane: PaneNo) {
        let Some(open) = self.panes.get(&pane) else {
            return;
        };
        let view = match self.shared.of_app(open.slot.app)[..] {
            [space] => key_of(space).map_or(View::Spaces, View::Space),
            _ => View::Spaces,
        };
        let Some((window, _)) = self.layout.find(pane) else {
            return;
        };
        let at = self.layout.window(window).map_or(0, |it| it.active + 1);
        if let Some(page) = self.open_page(At::Tab(window, at)) {
            self.show_view(page, view);
            self.write_pages();
        }
    }

    // --- What the broker says

    pub(crate) fn on_members(
        &mut self,
        pane: PaneNo,
        visit: u64,
        members: Option<Vec<MemberInfo>>,
    ) {
        if let Some(page) = self.page_at(pane, visit) {
            if members.is_none() {
                page.message = Some("The broker does not say who is there".into());
            }
            page.visit.members = members.or(page.visit.members.take());
        }
    }

    fn page_at(&mut self, pane: PaneNo, visit: u64) -> Option<&mut Page> {
        let page = self.pages.get_mut(&pane);
        page.filter(|page| page.visit.number == visit)
    }

    pub(crate) fn on_reply(&mut self, pane: PaneNo, visit: u64, reply: Option<Reply>) {
        // These are true for all pages.
        match &reply {
            Some(Reply::Me(name)) => {
                let is_first = self.shared.me.is_none();
                self.shared.me.clone_from(name);
                if is_first && let Some(name) = name {
                    self.fill_field(pane, visit, View::Name(What::Me), name);
                }
                return;
            }
            Some(Reply::Network(network)) => {
                let is_first = self.shared.network.is_none();
                let address = network.address.clone().unwrap_or_default();
                self.shared.network = Some(network.clone());
                if is_first {
                    self.fill_field(pane, visit, View::Network, &address);
                }
                return;
            }
            Some(Reply::Pairing(state)) => {
                let is_over = matches!(state, ShellPairingReply::None);
                self.shared.pairing = (!is_over).then(|| state.clone());
                // Nobody presses a button for something else than what they have read.
                for page in self.pages.values_mut() {
                    if page.view == View::Pair {
                        page.visit.sure = None;
                    }
                }
                return;
            }
            _ => {}
        }
        let Some(page) = self.page_at(pane, visit) else {
            return;
        };
        // The page asks these again by itself.
        let is_asked_again = matches!(reply, Some(Reply::IsUsed(_) | Reply::Look(_)));
        if !matches!(reply, Some(Reply::IsUsed(_))) {
            page.visit.is_busy = false;
        }
        let (mut next, mut failed) = (None, None);
        match reply {
            None => failed = Some("The broker does not answer".into()),
            Some(Reply::NewSpace(reply)) => match reply {
                ShellNewSpaceReply::Ok => next = Some(View::Spaces),
                ShellNewSpaceReply::Failed { reason } => failed = Some(reason),
            },
            Some(Reply::SetName(reply)) => match reply {
                ShellSetNameReply::Ok => next = Some(page.view.back()),
                ShellSetNameReply::Failed { reason } => failed = Some(reason),
            },
            Some(Reply::Invite(ShellInviteReply::Failed { reason })) => failed = Some(reason),
            Some(Reply::Invite(reply)) => page.visit.invited = Some(reply),
            Some(Reply::IsUsed(is_used)) => {
                if is_used {
                    page.visit.invited = None;
                    page.visit.picture = None;
                    let text = "Somebody has used the invitation, so it is of no use anymore.";
                    page.visit.done = vec![text.into()];
                }
            }
            Some(Reply::Look(ShellLookReply::Cannot { reason })) => {
                page.visit.looked = None;
                failed = Some(reason);
            }
            Some(Reply::Look(reply)) => page.visit.looked = Some(reply),
            Some(Reply::Join(reply)) => match reply {
                ShellJoinReply::Ok => {
                    // It is not only looked at anymore.
                    page.visit.looked = None;
                    next = Some(View::Spaces);
                }
                ShellJoinReply::Failed { reason } => failed = Some(reason),
            },
            Some(Reply::Leave(reply)) => match reply {
                ShellLeaveReply::Ok => next = Some(View::Spaces),
                ShellLeaveReply::Failed { reason } => failed = Some(reason),
            },
            Some(Reply::RemoveComputer(reply)) => match reply {
                ShellRemoveComputerReply::Removed { spaces, kept } => {
                    page.visit.done = removed_text(spaces, &kept);
                }
                ShellRemoveComputerReply::Failed { reason } => failed = Some(reason),
            },
            Some(Reply::PairingCode(reply)) => match reply {
                ShellPairingCodeReply::Ok => next = Some(View::Pair),
                ShellPairingCodeReply::Failed { reason } => failed = Some(reason),
            },
            Some(Reply::PairWith(reply)) => match reply {
                ShellPairWithReply::Ok => next = Some(View::Pair),
                ShellPairWithReply::Failed { reason } => failed = Some(reason),
            },
            Some(Reply::AgreeToPair(reply)) => match reply {
                ShellAgreeToPairReply::Ok => {}
                ShellAgreeToPairReply::Failed { reason } => failed = Some(reason),
            },
            Some(Reply::SetNetwork(reply)) => match reply {
                ShellSetNetworkReply::Ok => page.visit.done = vec!["It is saved.".into()],
                ShellSetNetworkReply::Failed { reason } => failed = Some(reason),
            },
            Some(_) => {}
        }
        page.message = failed.map(|reason| clean_text(&reason));
        match next {
            Some(view) => self.show_view(pane, view),
            None if !is_asked_again => self.read_shared(pane),
            None => {}
        }
    }

    /// What was not known yet when the user came here, if they have not written anything meanwhile.
    fn fill_field(&mut self, pane: PaneNo, visit: u64, view: View, text: &str) {
        let page = self.page_at(pane, visit).filter(|page| page.view == view);
        let field = page.and_then(|page| page.visit.field.as_mut());
        if let Some(field) = field.filter(|field| field.text().is_empty()) {
            field.insert(text);
        }
    }

    // --- What the user does

    pub(crate) fn act_in_shared(&mut self, pane: PaneNo, act: Do) {
        let Some(page) = self.pages.get_mut(&pane) else {
            return;
        };
        let (view, number) = (page.view, page.visit.number);
        if page.visit.is_busy || act == Do::Field {
            return;
        }
        if act.is_final() && page.visit.sure.as_ref() != Some(&act) {
            page.visit.sure = Some(act);
            return;
        }
        page.visit.sure = None;
        let written = page
            .visit
            .field
            .as_ref()
            .map(|field| field.text().to_owned());
        let written = written.unwrap_or_default();
        let call = match (act, view) {
            (Do::Copy(text), _) => {
                page.visit.done = vec!["It is copied.".into()];
                self.copy_text(&text);
                return;
            }
            (Do::Create, View::NewSpaceIn(database)) => Call::NewSpace {
                database: database.to_vec(),
                name: written,
            },
            (Do::Seen, View::Space((database, space))) => Call::Seen {
                database: database.to_vec(),
                space,
            },
            (Do::Leave, View::Space((database, space))) => Call::Leave {
                database: database.to_vec(),
                space,
            },
            (Do::Invite { role, agreed }, View::Invite((database, space))) => {
                page.visit.role = Some(role.clone());
                page.visit.done.clear();
                Call::Invite {
                    database: database.to_vec(),
                    space,
                    role,
                    agreed,
                }
            }
            (Do::Look, View::Join) => Call::Look {
                invitation: written,
            },
            (Do::Join, View::Join) => Call::Join {
                invitation: written,
            },
            (Do::SaveName, View::Name(what)) => Call::SetName {
                what: nameable(what),
                name: Some(written),
            },
            (Do::Confirm(name), View::Name(what)) => Call::SetName {
                what: nameable(what),
                name: Some(name),
            },
            (Do::ForgetName, View::Name(what)) => Call::SetName {
                what: nameable(what),
                name: None,
            },
            (Do::RemoveComputer, View::Computer(connection)) => Call::RemoveComputer {
                connection: connection.to_vec(),
            },
            (Do::ShowCode, View::Computers) => Call::PairingCode {},
            (Do::PairWith, View::PairWith) => Call::PairWith { code: written },
            (Do::Agree(same), View::Pair) => Call::AgreeToPair { same },
            (Do::Announce(announces), View::Network) => {
                let network = self.shared.network.as_ref();
                let address = network.and_then(|network| network.address.clone());
                Call::SetNetwork {
                    network: Network { announces, address },
                }
            }
            (Do::SaveNetwork, View::Network) => {
                let Some(network) = &self.shared.network else {
                    return;
                };
                Call::SetNetwork {
                    network: Network {
                        announces: network.announces,
                        address: (!written.is_empty()).then_some(written),
                    },
                }
            }
            _ => return,
        };
        page.message = None;
        page.visit.is_busy = true;
        self.broker.ask(Question::Call(pane, number, call));
    }

    /// What `Enter` does on this page.
    fn enter(&mut self, pane: PaneNo) {
        let Some(page) = self.pages.get(&pane) else {
            return;
        };
        let act = match page.view {
            View::NewSpaceIn(_) => Do::Create,
            // Once it is there, the user reads it, and presses the button.
            View::Join if page.visit.looked.is_none() => Do::Look,
            View::Name(_) => Do::SaveName,
            View::PairWith => Do::PairWith,
            View::Network => Do::SaveNetwork,
            _ => return,
        };
        self.act_in_shared(pane, act);
        self.write_pages();
    }

    /// The field that the user writes in, if this page has one now.
    fn field_in(&mut self, pane: PaneNo) -> Option<&mut Field> {
        let page = self.pages.get_mut(&pane)?;
        // What the page is about must not change below what it says about it.
        let is_fixed = page.visit.is_busy || page.visit.looked.is_some();
        page.visit.field.as_mut().filter(|_| !is_fixed)
    }

    pub(crate) fn key_in_page(&mut self, pane: PaneNo, key: &Key) {
        let modifiers = self.typing.all_modifiers();
        let Some(field) = self.field_in(pane) else {
            return;
        };
        match field.press(key, &modifiers) {
            Pressed::Nothing => {}
            Pressed::Changed => self.write_pages(),
            Pressed::Enter => self.enter(pane),
        }
    }

    pub(crate) fn write_in_page(&mut self, pane: PaneNo, text: &str) {
        if let Some(field) = self.field_in(pane) {
            field.insert(text);
            self.write_pages();
        }
    }

    /// Instead of everything that was there.
    pub(crate) fn write_over_page(&mut self, pane: PaneNo, text: &str) {
        if let Some(field) = self.field_in(pane) {
            field.clear();
            field.insert(text);
            self.write_pages();
        }
    }

    pub(crate) fn compose_in_page(&mut self, pane: PaneNo, text: &str) {
        if let Some(field) = self.field_in(pane) {
            field.compose(text);
            self.write_pages();
        }
    }

    fn copy_text(&mut self, text: &str) {
        if let Ok(content) = carry::text(text) {
            self.copy_content(content);
        }
    }
}

fn nameable(what: What) -> Nameable {
    match what {
        What::Me => Nameable::Me,
        What::Person(key, _) => Nameable::Person { key: key.to_vec() },
        What::Space((database, space)) => Nameable::Space {
            database: database.to_vec(),
            space,
        },
        What::Computer(connection) => Nameable::Computer {
            connection: connection.to_vec(),
        },
    }
}

// --- What is on the pages

/// The lines of a page about sharing.
pub(crate) fn write_shared(to: &mut Lines<'_>, page: &mut Page, shared: &Shared) {
    to.add("Back", "", Act::Show(page.view.back()));
    for done in &page.visit.done {
        to.text(done.clone());
    }
    match page.view {
        View::Spaces => write_spaces(to, shared),
        View::Space(key) => write_space(to, &page.visit, shared, key),
        View::NewSpace => write_places(to, shared),
        View::NewSpaceIn(_) => {
            to.text("All members of the space will see its name.".into());
            to.field(&page.visit, "Name of the space");
            to.button(&page.visit, "Create it", Do::Create);
        }
        View::Invite(key) => write_invite(to, &mut page.visit, shared, key),
        View::Join => write_join(to, &page.visit),
        View::Name(what) => write_name(to, &page.visit, shared, what),
        View::Computers => write_computers(to, page, shared),
        View::Computer(key) => write_computer(to, &page.visit, shared, key),
        View::PairWith => {
            to.text(
                "On the new computer, open the settings and then “Your computers”, and show a code \
                 there. Bring it here, and paste it with Ctrl+V."
                    .into(),
            );
            to.field(&page.visit, "Code");
            to.button(&page.visit, "Connect", Do::PairWith);
        }
        View::Pair => write_pairing(to, &mut page.visit, shared),
        View::Network => write_network(to, &page.visit, shared),
        View::Start | View::Settings | View::App(_) | View::Paths => {}
    }
}

impl Lines<'_> {
    fn field(&mut self, visit: &Visit, label: &str) {
        let Some(field) = &visit.field else { return };
        let (text, cursor) = self.fit_field(field);
        let look = Look::Field { cursor };
        self.add_with(label, &text, Act::Do(Do::Field), look);
    }

    /// A button that says when it works, and asks again if it has to.
    fn button(&mut self, visit: &Visit, text: &str, act: Do) {
        if visit.is_busy {
            self.add(text, "one moment", Act::Nothing);
        } else if visit.sure.as_ref() == Some(&act) {
            self.add(&format!("Really? {text}"), "press again", Act::Do(act));
        } else {
            self.add(text, "", Act::Do(act));
        }
    }

    /// Something that goes to another computer: as a picture, to copy, and to read.
    fn code(&mut self, visit: &mut Visit, text: &str) {
        let is_same = visit.picture.as_ref().is_some_and(|(of, _)| of == text);
        if !is_same {
            visit.picture = Some((text.to_owned(), Qr::new(text).map(Arc::new)));
        }
        if let Some((_, Some(qr))) = &visit.picture {
            self.picture(qr);
        }
        self.button(visit, "Copy it", Do::Copy(text.to_owned()));
        self.text(groups(text));
    }
}

/// Spaces make no difference in our codes. With them, a line ends between two letters that belong to
/// different words, and nothing is cut off.
fn groups(code: &str) -> String {
    let mut text = String::new();
    for (at, letter) in code.chars().enumerate() {
        if at > 0 && at % 8 == 0 {
            text.push(' ');
        }
        text.push(letter);
    }
    text
}

fn write_spaces(to: &mut Lines<'_>, shared: &Shared) {
    to.heading("Your spaces");
    match &shared.spaces {
        None => to.heading("The broker is looking for them"),
        Some(spaces) if spaces.is_empty() => to.heading("There are none yet"),
        Some(_) => {}
    }
    for space in shared.spaces.iter().flatten() {
        let name = format!("{} ({})", space_name(&space.name), clean(&space.app));
        let is_here = matches!(space.way, SpaceWay::Here | SpaceWay::Removed);
        match key_of(space).filter(|_| is_here) {
            Some(key) => to.add(&name, &short(space), Act::Show(View::Space(key))),
            None => to.add(&name, &short(space), Act::Nothing),
        }
        if let SpaceWay::Copying { done, total } = space.way {
            to.bar(percent(done, total));
        }
        if let Some(text) = way_text(space) {
            to.text(text);
        }
    }
    to.heading("More");
    to.add("New space", "", Act::Show(View::NewSpace));
    to.add("Join with an invitation", "", Act::Show(View::Join));
}

fn write_space(to: &mut Lines<'_>, visit: &Visit, shared: &Shared, key: SpaceKey) {
    let Some(space) = shared.space(key) else {
        return to.heading("This space is not here");
    };
    let now = now_ms();
    to.add(&space_name(&space.name), &clean(&space.app), Act::Nothing);
    for text in long(space, now) {
        to.text(text);
    }
    let status = space.status.as_ref();
    if status.is_some_and(|it| it.refused > 0 || it.stopped.is_some()) {
        to.button(visit, "I have read this", Do::Seen);
    }
    if space.way == SpaceWay::Removed {
        return to.button(visit, "Take it off the list", Do::Leave);
    }
    let is_owner = space.role == Some(Role::Owner) && space.way == SpaceWay::Here;
    if is_owner {
        to.add("Invite somebody", "", Act::Show(View::Invite(key)));
        let act = Act::Show(View::Name(What::Space(key)));
        to.add("Give the space another name", "", act);
    }
    to.heading("Who is here");
    for member in visit.members.iter().flatten() {
        let name = match member.is_me {
            true => clean(&member.person.text),
            false => person_name(&member.person),
        };
        let note = member_note(member, now);
        let person = <[u8; 32]>::try_from(&*member.person.key);
        match person.ok().filter(|_| !member.is_me) {
            Some(person) => {
                let act = Act::Show(View::Name(What::Person(person, key)));
                to.add(&name, &note, act);
            }
            None => to.add(&name, &note, Act::Nothing),
        }
        if member.devices > 1 {
            let computers = count(member.devices.into(), "computer", "computers");
            to.text(format!("With {computers}"));
        }
    }
    if visit.members.is_none() {
        to.heading("The broker is looking for them");
    }
    let members = visit.members.iter().flatten();
    let mut others = members.filter(|one| !one.is_me);
    if others.any(|one| one.person.by == NamedBy::Itself) {
        to.text(
            "Names in “ ” are chosen by those people themselves, and nobody has checked them. Press \
             one to confirm it."
                .into(),
        );
    }
    to.button(visit, "Leave this space", Do::Leave);
}

fn write_places(to: &mut Lines<'_>, shared: &Shared) {
    to.heading("For which app?");
    match &shared.places {
        None => to.heading("The broker is looking for them"),
        Some(places) if places.is_empty() => to.heading("No app with data is installed"),
        Some(_) => {}
    }
    for place in shared.places.iter().flatten() {
        if let Ok(database) = <[u8; 32]>::try_from(&*place.database) {
            let act = Act::Show(View::NewSpaceIn(database));
            to.add(&clean(&place.app), &clean(&place.name), act);
        }
    }
}

fn write_invite(to: &mut Lines<'_>, visit: &mut Visit, shared: &Shared, key: SpaceKey) {
    let space = shared.space(key);
    let name = space.map_or("?".into(), |space| space_name(&space.name));
    match visit.invited.clone() {
        Some(ShellInviteReply::Invited { text, expires }) => {
            let until = time_text(expires.saturating_mul(1_000), now_ms());
            let role = visit.role.as_ref().map_or("?", role_text);
            to.text(format!(
                "Whoever gets this first joins {name}, and {role}. So give it only to the person that \
                 you mean. It ends {until}."
            ));
            to.code(visit, &text);
        }
        Some(ShellInviteReply::Ask {
            paths,
            more,
            may_miss_paths,
        }) => {
            to.heading("Whoever joins could see more than this space");
            for path in &paths {
                let text = path_text(path).into_iter().map(|(text, _)| text);
                to.text(text.collect());
            }
            if more > 0 {
                to.text(format!(
                    "And in {} more.",
                    count(more.into(), "way", "ways")
                ));
            }
            if may_miss_paths {
                to.text("There may be more ways, because not all data is open yet.".into());
            }
            if let Some(role) = visit.role.clone() {
                let act = Do::Invite { role, agreed: true };
                to.button(visit, "Invite anyway", act);
            }
        }
        _ => {
            to.heading(&format!("Somebody new in {name}"));
            for (role, text) in [
                (Role::Reader, "They can only read"),
                (Role::Writer, "They can read and write"),
                (Role::Owner, "They are an owner, like you"),
            ] {
                let agreed = false;
                to.button(visit, text, Do::Invite { role, agreed });
            }
        }
    }
}

fn write_join(to: &mut Lines<'_>, visit: &Visit) {
    if visit.looked.is_none() {
        to.text("Paste the invitation here with Ctrl+V.".into());
        to.field(visit, "Invitation");
        return to.button(visit, "Look at it", Do::Look);
    }
    match &visit.looked {
        Some(ShellLookReply::Asking { owner }) => to.text(format!(
            "Waiting for the computer of {}. It has to be on, and connected to the internet.",
            person_name(owner)
        )),
        Some(ShellLookReply::Preview {
            name,
            app,
            owner,
            members,
            rows,
        }) => {
            to.add(&clean(name), &clean(app), Act::Nothing);
            to.text(format!("It is from {}.", person_name(owner)));
            to.text(format!(
                "The key of this person is {}.",
                key_text(&owner.key)
            ));
            let members = count((*members).into(), "member", "members");
            let rows = count(*rows, "entry", "entries");
            to.text(format!("It has {members} and {rows}."));
            to.button(visit, "Join", Do::Join);
        }
        _ => to.text(
            "It was refused. Maybe the invitation has ended, or somebody has used it.".into(),
        ),
    }
}

fn write_name(to: &mut Lines<'_>, visit: &Visit, shared: &Shared, what: What) {
    match what {
        What::Me => {
            to.text("Everybody in your spaces will see this name.".into());
            to.field(visit, "Your name");
        }
        What::Space(_) => {
            to.text("All members of the space will see its name.".into());
            to.field(visit, "Name of the space");
        }
        What::Computer(_) => {
            to.text("Only you will see this name, and only here.".into());
            to.field(visit, "Name of the computer");
        }
        What::Person(key, _) => {
            if let Some(members) = &visit.members {
                write_person(to, visit, members, key);
            }
            to.text("Only you will see a name that you give, and only on this computer.".into());
            to.field(visit, "Your name for them");
        }
    }
    to.button(visit, "Save it", Do::SaveName);
    if let What::Computer(key) = what
        && shared.computer(key).is_some_and(|it| it.name.is_some())
    {
        to.button(visit, "Forget its name", Do::ForgetName);
    }
}

fn write_person(to: &mut Lines<'_>, visit: &Visit, members: &[MemberInfo], key: [u8; 32]) {
    let Some(member) = members.iter().find(|one| one.person.key == key) else {
        return;
    };
    let person = &member.person;
    to.text(format!(
        "The key of this person is {}.",
        key_text(&person.key)
    ));
    match person.by {
        NamedBy::Itself => {
            let name = clean(&person.text);
            to.text(format!(
                "They call themselves {}. If you know that it is them, confirm it, or give them another \
                 name.",
                person_name(person)
            ));
            to.button(visit, &format!("This is really {name}"), Do::Confirm(name));
        }
        NamedBy::User | NamedBy::Owner => {
            to.text(format!("You call them {}.", person_name(person)));
            to.button(visit, "Forget this name", Do::ForgetName);
        }
    }
}

fn computer_note(computer: &Computer, now: u64) -> String {
    match computer.last_contact_ms {
        _ if computer.is_here => "this one".into(),
        _ if computer.is_connected => "connected".into(),
        Some(at) => format!("seen {}", time_text(at, now)),
        None => "not seen yet".into(),
    }
}

fn write_computers(to: &mut Lines<'_>, page: &Page, shared: &Shared) {
    to.heading("Your computers");
    if shared.computers.is_none() {
        to.heading("The broker is looking for them");
    }
    let now = now_ms();
    for computer in shared.computers.iter().flatten() {
        if let Ok(key) = <[u8; 32]>::try_from(&*computer.connection) {
            let act = Act::Show(View::Computer(key));
            to.add(&computer_name(computer), &computer_note(computer, now), act);
        }
    }
    to.heading("Another computer of yours");
    if shared.pairing.is_some() {
        return to.add(
            "Go on with the one that you have begun",
            "",
            Act::Show(View::Pair),
        );
    }
    to.text(
        "A new computer shows a code, and this one reads it. Then both have the same spaces."
            .into(),
    );
    to.button(&page.visit, "This one is new: show a code", Do::ShowCode);
    to.add("Add one that shows a code", "", Act::Show(View::PairWith));
}

fn write_computer(to: &mut Lines<'_>, visit: &Visit, shared: &Shared, key: [u8; 32]) {
    let Some(computer) = shared.computer(key) else {
        return to.heading("It is none of yours anymore");
    };
    let note = computer_note(computer, now_ms());
    to.add(&computer_name(computer), &note, Act::Nothing);
    let spaces = count(computer.spaces.into(), "space", "spaces");
    to.text(format!("It is in {spaces}."));
    let act = Act::Show(View::Name(What::Computer(key)));
    to.add("Give it another name", "", act);
    if !computer.is_here {
        to.text(
            "If it is lost, remove it from all spaces at once. Then it gets nothing new. What it has \
             already stays there."
                .into(),
        );
        to.button(visit, "Remove it from all spaces", Do::RemoveComputer);
    }
}

fn write_pairing(to: &mut Lines<'_>, visit: &mut Visit, shared: &Shared) {
    match &shared.pairing {
        None | Some(ShellPairingReply::None) => to.heading("Nothing is going on"),
        Some(ShellPairingReply::Waiting { code }) => {
            to.text(
                "On your other computer, open the settings and then “Your computers”, and add this one \
                 with the code. It works for 15 minutes."
                    .into(),
            );
            let code = code.clone();
            to.code(visit, &code);
        }
        Some(ShellPairingReply::Connecting) => to.text("Waiting for the other computer.".into()),
        Some(ShellPairingReply::Compare { digits, is_old }) => {
            to.add_with("Digits", &digits_text(digits), Act::Nothing, Look::Large);
            if *is_old {
                to.text(
                    "Look at the other computer. Does it show the same digits? If not, somebody else \
                     is in between. If you agree, it gets everything that is yours."
                        .into(),
                );
                to.button(visit, "The digits are the same", Do::Agree(true));
                to.button(visit, "They are different", Do::Agree(false));
            } else {
                to.text(
                    "Look at your other computer. If it shows the same digits, agree there.".into(),
                );
            }
        }
        Some(ShellPairingReply::Giving) => to.text("The spaces are on their way.".into()),
        Some(ShellPairingReply::Done { spaces }) => {
            let spaces = count((*spaces).into(), "space goes", "spaces go");
            to.text(format!("Both computers are yours now. {spaces} over."));
            to.add("Your spaces", "", Act::Show(View::Spaces));
        }
        Some(ShellPairingReply::Failed { reason }) => {
            to.text(format!("It did not work: {}", clean_text(reason)));
        }
    }
}

fn write_network(to: &mut Lines<'_>, visit: &Visit, shared: &Shared) {
    let Some(network) = &shared.network else {
        return to.heading("The broker is looking for it");
    };
    to.text(
        "Computers in the same network find each other if they show themselves. Others there can see \
         that FRT runs here, and recognise this computer, but not your name."
            .into(),
    );
    let (text, next) = match network.announces {
        true => ("This computer shows itself", "press to hide it"),
        false => ("This computer does not show itself", "press to show it"),
    };
    let act = Act::Do(Do::Announce(!network.announces));
    to.add(text, next, if visit.is_busy { Act::Nothing } else { act });
    to.text(
        "If you have opened a port in your router, enter the address under which others reach it, like \
         203.0.113.7:4040. Otherwise leave it empty."
            .into(),
    );
    to.field(visit, "Address");
    to.button(visit, "Save it", Do::SaveNetwork);
}
