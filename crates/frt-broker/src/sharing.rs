//! What the user can do with spaces that others share. A service of the runtime will offer this to
//! the user interface. Apps never can: whoever is in a space decides who else sees its rows.
//!
//! A person joins with [an invitation](Broker::invite), which goes to them as text. They can
//! [look](Broker::look) what the space is, and then [join](Broker::join) it.
//!
//! A device cannot remove itself from a space, because it would make the key that shuts it out. So
//! [leaving](Broker::leave) deletes the rows here and asks the others to do the rest. It is final:
//! the device of a database can come back into a space neither after that nor after a removal.

use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use frt_box::Request;
use frt_store::outside::Stage;
use frt_store::own::Role;
use frt_store::sync::{Decision, Member};
use frt_sync::contact::Address;
use frt_sync::crypto::{ConnectionKey, DeviceSecret, PersonKey, SpaceTag};
use frt_sync::decide::Wish;
use frt_sync::identity::{INVITATION_SECS, Invitation};
use frt_sync::names::{Name, PersonCard};
use frt_sync::outside::CannotLeave;
use frt_sync::server::{Server, ServerKey};

use crate::grants::{DatabaseId, now_unix_secs};
use crate::install::Manager;
use crate::life::Phase;
use crate::mailbox::WrongCode;
use crate::proto::store_control::{Call, Reply};
use crate::proto::{
    GivenName, NetworkRecord, OwnName, SpaceStateRecord, StoreControlInviteReply,
    StoreControlLeaveReply, StoreControlSpaceStateReply,
};
use crate::serve::Power;
use crate::shell_proto::{PersonName, SpaceName};
use crate::spaces::{Invited, SpaceEvent, SpaceEvents, Why};
use crate::state::{find_app, find_database};
use crate::{AppRefusedStats, Broker, StoreStatus};

/// How long an invitation waits for the addresses of this computer. Without them, it still works in
/// the same local network.
pub(crate) const ADDRESSES: Duration = Duration::from_secs(5);

/// An invitation to a space, to be sent as text. Whoever has it can join once within 7 days.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvitationText {
    pub text: String,
    /// Unix time in seconds.
    pub expires: u64,
}

/// What an invitation is for, as the device of the owner says it now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preview {
    pub database: DatabaseId,
    pub space: u64,
    /// Both names are from the invitation.
    pub name: String,
    pub app: String,
    pub members: u32,
    /// How many of them would be copied.
    pub rows: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Looked {
    Preview(Preview),
    /// The invitation is not valid, or not anymore. Nobody says why.
    Refused,
    /// The computer that has sent the invitation is not there.
    NotReached,
    Cannot(Obstacle),
}

/// The server of a space, see [`Broker::server_state`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerState {
    pub key: ServerKey,
    pub addresses: Vec<String>,
    /// An owner has removed it, but it still has something, or does not know yet.
    pub is_leaving: bool,
    /// This computer is connected with it, or was the last time it tried.
    pub reachable: bool,
    /// The server knows the space. Before that, a computer of an owner has to tell it.
    pub is_ready: bool,
    /// Unix time. `None` if there was no contact since the start.
    pub last_contact_ms: Option<u64>,
    /// What the space needs on the server.
    pub used_bytes: Option<u64>,
}

/// Why a server cannot be used for a space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CannotUse {
    Code(WrongCode),
    /// The space has another one, or still leaves it.
    HasServer,
}

impl fmt::Display for CannotUse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Code(wrong) => wrong.fmt(f),
            Self::HasServer => f.write_str("the space still has another server"),
        }
    }
}

/// Signature that a store needs, see `ListWanted` in `broker.frt`.
pub(crate) struct WantedList {
    /// Which store asks.
    pub run: u64,
    pub space: u64,
    pub id: u32,
    pub server: Vec<u8>,
    pub tag: [u8; 32],
    pub replaces: Option<[u8; 32]>,
    pub number: u64,
    pub connections: Vec<[u8; 32]>,
    pub adds_only: bool,
}

/// Other persons are owners of a space now, see `SignersWanted` in `broker.frt`.
pub(crate) struct WantedSigners {
    pub db: DatabaseId,
    pub space: u64,
    pub server: Vec<u8>,
    pub replaces: bool,
    pub owners: Vec<[u8; 32]>,
}

/// A space that this computer joins now. See [`Broker::away`] for how far it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Joining {
    pub database: DatabaseId,
    pub space: u64,
}

/// Why an invitation cannot be used here. This shows without asking anybody.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Obstacle {
    /// The app of the space is not installed, or not anymore. The inviting computer has this version.
    NeedsApp { app: String, version: u64 },
    /// The app has another schema here.
    NeedsVersion { app: String, version: u64 },
    /// The space is here already, or on its way.
    IsHere,
    /// This computer has left the space or was removed from it, and that is final.
    WasRemoved,
}

impl fmt::Display for Obstacle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NeedsApp { app, version } => write!(f, "needs the app {app}, version {version}"),
            Self::NeedsVersion { app, version } => write!(f, "needs version {version} of {app}"),
            Self::IsHere => f.write_str("the space is already here"),
            Self::WasRemoved => f.write_str("this computer was in the space and cannot come back"),
        }
    }
}

pub(crate) fn readable(name: &str) -> io::Result<Name> {
    Name::new(name).map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err))
}

/// An invitation that somebody has sent to the user.
pub(crate) fn read(text: &str) -> io::Result<Invitation> {
    let invitation = Invitation::from_text(text.trim());
    invitation.map_err(|err| {
        let text = format!("this is not an invitation: {err}");
        io::Error::new(io::ErrorKind::InvalidInput, text)
    })
}

fn refused(what: &str, reason: impl std::fmt::Debug) -> io::Error {
    io::Error::other(format!("{what}: the store refused: {reason:?}"))
}

impl Broker {
    fn directory(&self) -> io::Result<&crate::spaces::Directory> {
        let directory = self.directory.as_deref();
        directory.ok_or_else(|| io::Error::other("fixed broker has no spaces to share"))
    }

    /// Invite somebody to a space with a role. Only an owner can. The name is how others see the
    /// space before they join. This also starts the sync service, because somebody can come now.
    pub fn invite(
        &self,
        id: DatabaseId,
        space: u64,
        name: &str,
        role: Role,
    ) -> io::Result<InvitationText> {
        // Not on the worker, which has to start the service.
        let addresses = self.event_loop.control().addresses(ADDRESSES)?;
        let name = name.to_owned();
        self.manage(move |m| m.invite(id, space, name, Some(role), None, addresses))
    }

    /// Ask what an invitation is for. This uses up nothing. It waits at most this long for the computer
    /// that has sent it.
    pub fn look(&self, text: &str, timeout: Duration) -> io::Result<Looked> {
        let until = Instant::now() + timeout;
        let events = self.space_events()?;
        let invitation = read(text)?;
        let (space, name) = (invitation.space, invitation.space_name.clone());
        let app = invitation.database.app.clone();
        let text = text.trim().to_owned();
        let database = match self.manage(move |m| m.look(text, &invitation))? {
            Ok(database) => database,
            Err(obstacle) => return Ok(Looked::Cannot(obstacle)),
        };
        loop {
            // Without the store, nobody asks anymore.
            let away = self.directory()?.lock().away(database, space);
            match away.map(|away| away.stage) {
                Some(Stage::Preview { members, rows }) => {
                    return Ok(Looked::Preview(Preview {
                        database,
                        space,
                        name,
                        app,
                        members,
                        rows,
                    }));
                }
                Some(Stage::Refused) => return Ok(Looked::Refused),
                Some(Stage::Asking) => {}
                _ => return Ok(Looked::NotReached),
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                self.manage(move |m| m.stop_looking(database, space))?;
                return Ok(Looked::NotReached);
            }
            events.next(left);
        }
    }

    /// Get the space of an invitation. This returns at once, and goes on for as long as it takes, also
    /// after a restart. [`Broker::leave`] gives it up.
    pub fn join(&self, text: &str) -> io::Result<Result<Joining, Obstacle>> {
        let invitation = read(text)?;
        let text = text.trim().to_owned();
        self.manage(move |m| m.join(text, &invitation))
    }

    /// How far this computer is with spaces that it joins or has left. One that it has joined is also
    /// in [`Broker::spaces`]. After [`Stage::Refused`], nothing more happens.
    pub fn away(&self, id: DatabaseId) -> io::Result<BTreeMap<u64, Stage>> {
        let all = self.directory()?.lock().all_away(id).into_iter();
        let all = all.filter(|(_, away)| away.why != Why::Look);
        Ok(all.map(|(space, away)| (space, away.stage)).collect())
    }

    /// Leave a space, or give up joining it. The rows here are deleted, with all changes that nobody
    /// else has got yet. This computer stays in the list of members until the computer of an owner, or
    /// another one of the user, was reached and has removed it.
    pub fn leave(&self, id: DatabaseId, space: u64) -> io::Result<Result<(), CannotLeave>> {
        self.manage(move |m| m.leave(id, space))
    }

    /// What decides how much energy the sync service may use: whether the computer runs on its battery,
    /// and whether the user sees an app that uses a shared space. On battery without one, connections
    /// end after 30 seconds without use, and the others are asked only every 5 minutes.
    pub fn set_power(&self, battery: bool, visible: bool) {
        let power = Power { battery, visible };
        self.event_loop.control().set_power(power);
    }

    /// Take a person with all their devices out of a space. Only an owner can.
    pub fn remove_member(
        &self,
        id: DatabaseId,
        space: u64,
        person: PersonKey,
    ) -> io::Result<Decision> {
        self.govern(id, space, Wish::RemoveMember { person })
    }

    /// What the user wants to be called. Everybody in all their spaces hears it, those who are not
    /// reachable now later.
    pub fn set_my_name(&self, name: &str) -> io::Result<()> {
        let name = readable(name)?;
        self.manage(move |m| m.set_my_name(&name))
    }

    pub fn my_name(&self) -> io::Result<Option<String>> {
        self.manage(|m| Ok(m.state.me.as_ref().map(|me| me.name.clone())))
    }

    /// What the user calls somebody else, or `None` for what that person calls themselves. Nobody
    /// else hears of it.
    pub fn set_name_of(&self, person: PersonKey, name: Option<&str>) -> io::Result<()> {
        let name = name.map(readable).transpose()?;
        self.manage(move |m| m.set_name_of(person, name.as_ref()))
    }

    /// Name a space for everybody in it. Only an owner can.
    pub fn set_space_name(&self, id: DatabaseId, space: u64, name: &str) -> io::Result<Decision> {
        let name = readable(name)?;
        self.govern(id, space, Wish::SetSpaceName { name })
    }

    /// How to show a space.
    pub fn space_name(&self, id: DatabaseId, space: u64) -> io::Result<SpaceName> {
        self.manage(move |m| Ok(m.names().space((id, space))))
    }

    /// How to show the members of a space. This starts no store.
    pub fn member_names(&self, id: DatabaseId, space: u64) -> io::Result<Vec<PersonName>> {
        self.manage(move |m| Ok(m.names().members((id, space))))
    }

    /// Who is in a space, as its store has said last. This starts no store. `None` if it has no such
    /// space, or has not opened yet since the list was lost.
    pub fn members(&self, id: DatabaseId, space: u64) -> io::Result<Option<Vec<Member>>> {
        let spaces = self.directory()?.lock();
        Ok(spaces.members(id, space).map(<[_]>::to_vec))
    }

    /// Whether somebody has removed this computer from a space. The rows stay, but nothing new comes,
    /// and [`Broker::members`] are the ones from before.
    pub fn was_removed(&self, id: DatabaseId, space: u64) -> io::Result<bool> {
        Ok(self.directory()?.lock().was_removed(id, space))
    }

    /// The numbers of the spaces of a database, also without its store.
    pub fn spaces(&self, id: DatabaseId) -> io::Result<Vec<u64>> {
        Ok(self.directory()?.lock().spaces_of(id))
    }

    /// How far a space has come. This starts the store.
    pub fn space_state(&self, id: DatabaseId, space: u64) -> io::Result<SpaceStateRecord> {
        self.manage(move |m| m.space_state(id, space))
    }

    /// Use the server of this code for a space. Only an owner can, and everybody in the space sees it.
    /// The server keeps messages until all devices have them, and can read none of them.
    ///
    /// The code of the server that the space already has only changes its addresses. Another one is
    /// refused until the first one is [removed](Broker::remove_server) everywhere.
    pub fn set_server(
        &self,
        id: DatabaseId,
        space: u64,
        code: &str,
    ) -> io::Result<Result<Decision, CannotUse>> {
        let code = code.to_owned();
        self.manage(move |m| m.set_server(id, space, &code))
    }

    /// Only an owner can. A computer of an owner tells the server to delete everything, once all others
    /// know. If the server cannot be reached, it does so itself after 30 days.
    pub fn remove_server(&self, id: DatabaseId, space: u64) -> io::Result<Decision> {
        self.govern(id, space, Wish::SetServer { server: None })
    }

    /// `None` if the space has no server. Changes come as [`SpaceEvent::StateChanged`].
    pub fn server_state(&self, id: DatabaseId, space: u64) -> io::Result<Option<ServerState>> {
        self.manage(move |m| m.server_state(id, space))
    }

    /// Changes to members and states of spaces from now on.
    pub fn space_events(&self) -> io::Result<SpaceEvents> {
        Ok(self.directory()?.log().subscribe())
    }

    /// Whether to announce this computer in local networks, and an address of it that the user knows,
    /// for example the one of the router. Counts at once.
    pub fn set_network(&self, announce: bool, entered: Option<SocketAddr>) -> io::Result<()> {
        self.manage(move |m| m.set_network(announce, entered))
    }

    pub fn sync_status(&self) -> io::Result<StoreStatus> {
        self.event_loop.control().sync_status()
    }

    /// `None` if the sync service is not running.
    #[must_use]
    pub fn sync_pid(&self) -> Option<u32> {
        self.processes.lock().unwrap().sync()?.pid()
    }

    #[must_use]
    pub fn sync_stats(&self) -> Option<AppRefusedStats> {
        self.event_loop.sync_stats()
    }

    /// What the sync service has written, up to its end.
    #[doc(hidden)]
    pub fn take_sync_output(&self) -> (String, String) {
        let process = self.processes.lock().unwrap().sync();
        process.map(|p| p.take_output()).unwrap_or_default()
    }
}

impl Manager {
    fn set_server(
        &mut self,
        id: DatabaseId,
        space: u64,
        code: &str,
    ) -> io::Result<Result<Decision, CannotUse>> {
        let owners: Vec<_> = {
            let spaces = self.directory.lock();
            let members = spaces.members(id, space).unwrap_or_default().iter();
            let owners = members.filter(|member| member.role.is_owner());
            owners.map(|member| member.person).collect()
        };
        let mut server = match self.person().server(code, &owners) {
            Ok(server) => server,
            Err(wrong) => return Ok(Err(CannotUse::Code(wrong))),
        };
        if let Some(has) = self.space_state(id, space)?.server {
            if has.leaving || has.key != server.key.0 {
                return Ok(Err(CannotUse::HasServer));
            }
            let addresses = std::mem::take(&mut server.addresses);
            server = Server {
                addresses,
                ..Server::decode(&has.entry).map_err(io::Error::other)?
            };
        }
        let server = Some(server);
        self.govern(id, space, &Wish::SetServer { server }).map(Ok)
    }

    fn server_state(&mut self, id: DatabaseId, space: u64) -> io::Result<Option<ServerState>> {
        let server = self.space_state(id, space)?.server;
        let contact = self.directory.lock().server(id, space);
        Ok(server.map(|server| ServerState {
            key: ServerKey(server.key),
            addresses: server.addresses,
            is_leaving: server.leaving,
            reachable: contact.reachable,
            is_ready: contact.known,
            last_contact_ms: contact.last_contact_ms,
            used_bytes: contact.used_bytes,
        }))
    }

    /// The store knows who the owners are, and cannot make a key that only they can read.
    pub(crate) fn renew_signers(&mut self, wanted: &WantedSigners) -> io::Result<()> {
        let server = Server::decode(&wanted.server).map_err(io::Error::other)?;
        let owners: Vec<_> = wanted.owners.iter().copied().map(PersonKey).collect();
        let wish = self.person().signers(&server, wanted.replaces, &owners);
        let wish =
            wish.ok_or_else(|| io::Error::other("this person does not have the last one"))?;
        // If something is in the way, the store asks again.
        self.govern(wanted.db, wanted.space, &wish)?;
        Ok(())
    }

    /// The store knows the members, but not the key that signs.
    pub(crate) fn sign_list(&self, wanted: WantedList) -> io::Result<()> {
        let server = Server::decode(&wanted.server).map_err(io::Error::other)?;
        let connections: Vec<_> = wanted.connections.into_iter().map(ConnectionKey).collect();
        let list = self.person().mailbox_list(
            &server,
            SpaceTag(wanted.tag),
            wanted.replaces.map(SpaceTag),
            &connections,
            wanted.adds_only,
            wanted.number,
        );
        // If the store has ended meanwhile, the next one asks again.
        let call = Call::ListSigned {
            space: wanted.space,
            id: wanted.id,
            list: list.map(|list| Request::Register(list).encode()),
        };
        self.control.rpc(wanted.run, call, self.times.command)?;
        Ok(())
    }

    pub(crate) fn space_state(
        &mut self,
        id: DatabaseId,
        space: u64,
    ) -> io::Result<SpaceStateRecord> {
        let run = self.need_store(id)?;
        self.state_from(run, id, space)
    }

    /// From a store that runs.
    pub(crate) fn state_from(
        &mut self,
        run: u64,
        id: DatabaseId,
        space: u64,
    ) -> io::Result<SpaceStateRecord> {
        let call = Call::SpaceState { space };
        match self.control.rpc(run, call, self.times.command)? {
            Reply::SpaceState(StoreControlSpaceStateReply::State { state }) => {
                self.states.insert((id, space), state.clone());
                Ok(state)
            }
            other => Err(refused("state of a space", other)),
        }
    }

    pub(crate) fn set_network(
        &mut self,
        announce: bool,
        entered: Option<SocketAddr>,
    ) -> io::Result<()> {
        if entered.is_some_and(|it| Address::new(it.ip(), it.port()).is_none()) {
            let text = "Nobody else can reach this address";
            return Err(io::Error::new(io::ErrorKind::InvalidInput, text));
        }
        let network = NetworkRecord {
            announce,
            entered: entered.map(|address| address.to_string()),
        };
        if self.state.network != network {
            let mut state = self.state.clone();
            state.network = network.clone();
            self.save(state)?;
            self.control.set_network(network);
        }
        Ok(())
    }

    /// What the user wants to be called, signed.
    pub(crate) fn card(&self) -> Option<PersonCard> {
        let me = self.state.me.as_ref()?;
        // Nothing else was ever saved.
        let name = Name::new(&me.name).ok()?;
        Some(self.person().card(name, me.number))
    }

    pub(crate) fn set_name_of(&mut self, person: PersonKey, name: Option<&Name>) -> io::Result<()> {
        let mut state = self.state.clone();
        state.people.retain(|given| given.person != person.0);
        state.people.extend(name.map(|name| GivenName {
            person: person.0,
            name: name.to_string(),
        }));
        if state.people == self.state.people {
            return Ok(());
        }
        self.save(state)?;
        self.directory.log().tell(SpaceEvent::PairingChanged);
        Ok(())
    }

    pub(crate) fn set_my_name(&mut self, name: &Name) -> io::Result<()> {
        let before = self.state.me.as_ref();
        if before.is_some_and(|me| me.name == name.as_str()) {
            return Ok(());
        }
        // With the clock, also a broker that has lost its state finds a higher one.
        let next = before.map_or(0, |me| me.number.saturating_add(1));
        let mut state = self.state.clone();
        state.me = Some(OwnName {
            name: name.to_string(),
            number: next.max(now_unix_secs()),
        });
        self.save(state)?;
        let Some(card) = self.card() else {
            return Ok(());
        };
        // All others get it when they open, and nobody else is in their spaces now.
        let shared = self.directory.lock().shared(now_unix_secs());
        let databases: Vec<_> = self.state.databases.iter().map(|db| db.id).collect();
        for id in databases {
            let is_running = || {
                let status = self.control.store_status(id);
                status.is_ok_and(|status| status.phase != Phase::Stopped)
            };
            if !shared.contains(&id) && !is_running() {
                continue;
            }
            let card = card.encode();
            let told = self
                .need_store(id)
                .and_then(|run| self.command(run, Call::SetCard { card }));
            // It gets the name when it opens the next time.
            if let Err(err) = told {
                eprintln!("frt-broker: a store has not heard the new name: {err}");
            }
        }
        Ok(())
    }

    /// Without a role, it is for another device of the user, on `computer`.
    pub(crate) fn invite(
        &mut self,
        id: DatabaseId,
        space: u64,
        name: String,
        role: Option<Role>,
        computer: Option<ConnectionKey>,
        addresses: Vec<String>,
    ) -> io::Result<InvitationText> {
        let run = self.need_store(id)?;
        let unknown = || io::Error::other("unknown database");
        let db = find_database(&self.state, &id).ok_or_else(unknown)?;
        let app = find_app(&self.state, db.defining_app).ok_or_else(unknown)?;
        let installed = app.installed.as_ref();
        let version = installed.map(|installed| installed.version);
        let version = version.ok_or_else(|| io::Error::other("the app is not installed"))?;
        let now = now_unix_secs();
        let expires = now + INVITATION_SECS;
        let call = Call::Invite {
            space,
            name,
            role: role.map(|role| role.as_u16() as u8),
            expires,
            publisher: app.publisher,
            app: app.name.clone(),
            version,
            database: db.name.clone(),
            schema_hash: db.schema_hash,
            connection: self.connection.0,
            addresses,
        };
        let text = match self.control.rpc(run, call, self.times.command)? {
            Reply::Invite(StoreControlInviteReply::Invited { invitation }) => invitation,
            other => return Err(refused("invitation", other)),
        };
        let invitation = Invitation::from_text(&text).map_err(io::Error::other)?;
        let new = Invited {
            space,
            secret_hash: invitation.secret_hash(),
            role,
            expires,
            used_by: None,
            computer,
            is_withdrawn: false,
        };
        // Before anybody can have it, so that the service also waits for them after a crash.
        self.directory.lock().invited(id, new, now);
        self.keep_spaces()?;
        self.directory.log().tell(SpaceEvent::MembersChanged {
            database: id,
            space,
        });
        self.control.spaces_changed();
        Ok(InvitationText { text, expires })
    }

    /// The database that a space with this invitation belongs to. Nobody else hears that somebody has
    /// asked.
    pub(crate) fn place(&self, invitation: &Invitation) -> Result<DatabaseId, Obstacle> {
        let wanted = &invitation.database;
        let (app, version) = (wanted.app.clone(), wanted.version);
        let mut apps = self.state.apps.iter();
        let found = apps.find(|one| {
            one.publisher == wanted.publisher && one.name == wanted.app && one.installed.is_some()
        });
        let Some(found) = found else {
            return Err(Obstacle::NeedsApp { app, version });
        };
        let mut databases = self.state.databases.iter();
        let fits = databases.find(|db| {
            db.defining_app == found.id
                && db.name == wanted.database
                && db.schema_hash == wanted.schema_hash
        });
        let Some(database) = fits.map(|db| db.id) else {
            return Err(Obstacle::NeedsVersion { app, version });
        };
        let space = invitation.space;
        let spaces = self.directory.lock();
        if spaces.was_removed(database, space) {
            return Err(Obstacle::WasRemoved);
        }
        if spaces.members(database, space).is_some() {
            return Err(Obstacle::IsHere);
        }
        match spaces.away(database, space) {
            Some(away) if away.why == Why::Leave => Err(Obstacle::WasRemoved),
            Some(away) if away.why == Why::Join && away.stage != Stage::Refused => {
                Err(Obstacle::IsHere)
            }
            _ => Ok(database),
        }
    }

    pub(crate) fn look(
        &mut self,
        text: String,
        invitation: &Invitation,
    ) -> io::Result<Result<DatabaseId, Obstacle>> {
        let call = Call::Look { invitation: text };
        self.begin(invitation, Why::Look, call)
    }

    pub(crate) fn join(
        &mut self,
        text: String,
        invitation: &Invitation,
    ) -> io::Result<Result<Joining, Obstacle>> {
        let space = invitation.space;
        let call = Call::Join { invitation: text };
        let begun = self.begin(invitation, Why::Join, call)?;
        self.keep_spaces()?;
        Ok(begun.map(|database| Joining { database, space }))
    }

    fn begin(
        &mut self,
        invitation: &Invitation,
        why: Why,
        call: Call,
    ) -> io::Result<Result<DatabaseId, Obstacle>> {
        let (id, space) = match self.place(invitation) {
            Ok(id) => (id, invitation.space),
            Err(obstacle) => return Ok(Err(obstacle)),
        };
        let run = self.need_store(id)?;
        // First, because the store can be faster than its answer.
        self.directory.lock().begin(id, space, why);
        let begun = self.command(run, call);
        if begun.is_err() {
            self.directory.lock().set_stage(id, space, Stage::Gone);
        }
        self.control.spaces_changed();
        begun.map(|()| Ok(id))
    }

    /// Not if the user has decided to join in the meantime.
    pub(crate) fn stop_looking(&mut self, id: DatabaseId, space: u64) -> io::Result<()> {
        let away = self.directory.lock().away(id, space);
        if away.is_some_and(|away| away.why == Why::Look) {
            // Only a space that is here can refuse this.
            let _ = self.leave(id, space)?;
        }
        Ok(())
    }

    pub(crate) fn leave(
        &mut self,
        id: DatabaseId,
        space: u64,
    ) -> io::Result<Result<(), CannotLeave>> {
        if self.directory.lock().put_away(id, space, false) {
            self.keep_spaces()?;
            return Ok(Ok(()));
        }
        let (is_here, away) = {
            let spaces = self.directory.lock();
            (spaces.members(id, space).is_some(), spaces.away(id, space))
        };
        match away {
            _ if is_here => {}
            Some(away) if away.why != Why::Leave => {}
            Some(_) => return Ok(Ok(())),
            None => return Err(io::Error::other("there is no such space")),
        }
        let run = self.need_store(id)?;
        let record = find_database(&self.state, &id);
        let record = record.ok_or_else(|| io::Error::other("unknown database"))?;
        let device = DeviceSecret::from_seed(record.device_seed.0).public();
        let request = self.person().leave(space, device).encode();
        let left = match self
            .control
            .rpc(run, Call::Leave { request }, self.times.command)?
        {
            Reply::Leave(StoreControlLeaveReply::Ok) => Ok(()),
            Reply::Leave(StoreControlLeaveReply::IsHome) => Err(CannotLeave::IsHome),
            Reply::Leave(StoreControlLeaveReply::NobodyCan) => Err(CannotLeave::NobodyCan),
            Reply::Leave(StoreControlLeaveReply::NobodyKnown) => Err(CannotLeave::NobodyKnown),
            other => return Err(refused("leaving a space", other)),
        };
        if !is_here {
            // It was only a question or a wish. The store may have forgotten it already.
            self.directory.lock().set_stage(id, space, Stage::Gone);
        }
        if left.is_ok() {
            // It was removed before, and the store had not told yet that its copy goes.
            self.directory.lock().put_away(id, space, true);
        }
        self.keep_spaces()?;
        self.control.spaces_changed();
        Ok(left)
    }
}
