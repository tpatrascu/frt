//! What the user can do with spaces that others share. A service of the runtime will offer this to
//! the user interface. Apps never can: whoever is in a space decides who else sees its rows.
//!
//! A person joins with [an invitation](Broker::invite), which goes to them as text. Reading one and
//! joining with it is not here yet. Neither is leaving: a device cannot remove itself, because it
//! would make the key that shuts it out. An owner or another device of the person can do it.

use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use frt_store::own::Role;
use frt_store::sync::{Decision, Member};
use frt_sync::crypto::PersonKey;
use frt_sync::decide::Wish;
use frt_sync::identity::INVITATION_SECS;

use crate::grants::{DatabaseId, now_unix_secs};
use crate::install::Manager;
use crate::proto::store_control::{Call, Reply};
use crate::proto::{
    NetworkRecord, SpaceStateRecord, StoreControlInviteReply, StoreControlSpaceStateReply,
};
use crate::spaces::{SpaceEvent, SpaceEvents};
use crate::state::{find_app, find_database};
use crate::{AppRefusedStats, Broker, StoreStatus};

/// How long an invitation waits for the addresses of this computer. Without them, it still works in
/// the same local network.
const ADDRESSES: Duration = Duration::from_secs(3);

/// An invitation to a space, to be sent as text. Whoever has it can join once within 7 days.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvitationText {
    pub text: String,
    /// Unix time in seconds.
    pub expires: u64,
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
        self.manage(move |m| m.invite(id, space, name, role, addresses))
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
        self.manage(move |m| {
            let run = m.need_store(id)?;
            let call = Call::SpaceState { space };
            match m.control.rpc(run, call, m.times.command)? {
                Reply::SpaceState(StoreControlSpaceStateReply::State { state }) => Ok(state),
                other => Err(refused("state of a space", other)),
            }
        })
    }

    /// Changes to members and states of spaces from now on.
    pub fn space_events(&self) -> io::Result<SpaceEvents> {
        Ok(self.directory()?.log().subscribe())
    }

    /// Whether to announce this computer in local networks, and an address of it that the user knows,
    /// for example the one of the router. Counts at once.
    pub fn set_network(&self, announce: bool, entered: Option<SocketAddr>) -> io::Result<()> {
        self.manage(move |m| {
            let network = NetworkRecord {
                announce,
                entered: entered.map(|address| address.to_string()),
            };
            if m.state.network != network {
                let mut state = m.state.clone();
                state.network = network.clone();
                m.save(state)?;
                m.control.set_network(network);
            }
            Ok(())
        })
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
    fn invite(
        &mut self,
        id: DatabaseId,
        space: u64,
        name: String,
        role: Role,
        addresses: Vec<String>,
    ) -> io::Result<InvitationText> {
        let run = self.need_store(id)?;
        let unknown = || io::Error::other("unknown database");
        let db = find_database(&self.state, &id).ok_or_else(unknown)?;
        let app = find_app(&self.state, db.defining_app).ok_or_else(unknown)?;
        let expires = now_unix_secs() + INVITATION_SECS;
        let call = Call::Invite {
            space,
            name,
            role: role.as_u16() as u8,
            expires,
            publisher: app.publisher,
            app: app.name.clone(),
            database: db.name.clone(),
            schema_hash: db.schema_hash,
            connection: self.connection.0,
            addresses,
        };
        let text = match self.control.rpc(run, call, self.times.command)? {
            Reply::Invite(StoreControlInviteReply::Invited { invitation }) => invitation,
            other => return Err(refused("invitation", other)),
        };
        // Before anybody can have it, so that the service also waits for them after a crash.
        self.directory.lock().invited(id, space, expires);
        self.keep_spaces()?;
        self.directory.log().tell(SpaceEvent::MembersChanged {
            database: id,
            space,
        });
        self.control.spaces_changed();
        Ok(InvitationText { text, expires })
    }
}
