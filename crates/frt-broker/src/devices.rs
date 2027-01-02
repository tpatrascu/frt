//! The computers of the user.
//!
//! Each database is a device of its own, with its own key in the list of members. What makes a computer
//! out of them is the key with which its sync service connects. Everybody in a space says it to the
//! others, so it is only as true as the store of the space. Nothing but this list depends on it.

use std::collections::BTreeMap;
use std::io;

use frt_store::sync::Decision;
use frt_sync::crypto::{ConnectionKey, DeviceKey};
use frt_sync::decide::Wish;
use frt_sync::names::Name;

use crate::Broker;
use crate::flow::SpaceKey;
use crate::grants::DatabaseId;
use crate::install::Manager;
use crate::proto::{DeviceName, SpaceStateRecord};
use crate::sharing::readable;
use crate::spaces::SpaceEvent;

/// A computer of the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnDevice {
    pub connection: ConnectionKey,
    /// What the user calls it. For this computer, its own name at first.
    pub name: Option<String>,
    /// It is this one.
    pub is_here: bool,
    pub is_connected: bool,
    /// Unix time in milliseconds. `None` if there was no contact since the stores were opened.
    pub last_contact_ms: Option<u64>,
    /// How many spaces it has together with this computer.
    pub spaces: u32,
}

/// Why a computer is still in a space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kept {
    /// It decides the order of the changes there, and nobody else can do that yet.
    IsHome,
    /// The store could not decide it now. Another attempt can work.
    Failed,
}

/// What has become of a lost computer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Removed {
    /// It is out of so many spaces.
    pub spaces: u32,
    pub kept: Vec<(SpaceKey, Kept)>,
}

impl Broker {
    /// The computers of the user, this one first. This starts the stores of all databases with spaces.
    pub fn own_devices(&self) -> io::Result<Vec<OwnDevice>> {
        self.manage(|m| Ok(m.own_devices()))
    }

    /// What the user calls one of their computers, or `None` for no name. Others do not hear of it.
    pub fn name_device(&self, connection: ConnectionKey, name: Option<&str>) -> io::Result<()> {
        let name = name.map(readable).transpose()?;
        self.manage(move |m| m.name_device(connection, name.as_ref()))
    }

    /// Take a lost computer out of all spaces at once. Everything new there is encrypted with keys that
    /// it does not get. It still has the key of the person, and this cannot be taken back.
    pub fn remove_own_device(&self, connection: ConnectionKey) -> io::Result<Removed> {
        self.manage(move |m| m.remove_own_device(connection))
    }
}

impl Manager {
    pub(crate) fn database_ids(&self) -> Vec<DatabaseId> {
        self.state.databases.iter().map(|db| db.id).collect()
    }

    /// The states of all spaces of the user, with the devices of the user in them.
    fn own_spaces(&mut self) -> Vec<(SpaceKey, Vec<DeviceKey>, SpaceStateRecord)> {
        let me = self.person().key();
        let spaces = self.directory.lock().spaces_with(me);
        let mut found = Vec::new();
        for (id, space) in spaces {
            let state = match self.space_state(id, space) {
                Ok(state) => state,
                Err(err) => {
                    eprintln!("frt-broker: devices of a space: {err}");
                    continue;
                }
            };
            let spaces = self.directory.lock();
            let members = spaces.members(id, space).unwrap_or_default();
            let own = members.iter().find(|member| member.person == me);
            let own = own.map_or(vec![], |member| member.devices.clone());
            drop(spaces);
            found.push(((id, space), own, state));
        }
        found
    }

    pub(crate) fn own_devices(&mut self) -> Vec<OwnDevice> {
        let here = self.connection;
        let name = |connection: ConnectionKey| {
            let mut given = self.state.devices.iter();
            let given = given.find(|one| one.connection == connection.0);
            given.map(|one| one.name.clone())
        };
        let new = |connection, name| OwnDevice {
            connection,
            name,
            is_here: connection == here,
            is_connected: connection == here,
            last_contact_ms: None,
            spaces: 0,
        };
        let own_name = self.own_device_name().map(|name| name.to_string());
        let mut all = BTreeMap::from([(here, new(here, own_name))]);
        // One that was paired may have no space yet, because its apps are missing.
        for given in &self.state.devices {
            let connection = ConnectionKey(given.connection);
            let named = || new(connection, name(connection));
            all.entry(connection).or_insert_with(named);
        }
        for (_, own, state) in self.own_spaces() {
            if let Some(this) = all.get_mut(&here) {
                this.spaces += 1;
            }
            for device in state.devices {
                let Some(connection) = device.connection.map(ConnectionKey) else {
                    continue;
                };
                if !own.contains(&DeviceKey(device.device)) || connection == here {
                    continue;
                }
                let one = all
                    .entry(connection)
                    .or_insert_with(|| new(connection, None));
                one.spaces += 1;
                one.is_connected |= device.connected;
                one.last_contact_ms = one.last_contact_ms.max(device.last_contact_ms);
            }
        }
        let mut all: Vec<_> = all.into_values().collect();
        all.sort_by_key(|device| !device.is_here);
        all
    }

    pub(crate) fn name_device(
        &mut self,
        connection: ConnectionKey,
        name: Option<&Name>,
    ) -> io::Result<()> {
        let mut state = self.state.clone();
        state.devices.retain(|one| one.connection != connection.0);
        state.devices.extend(name.map(|name| DeviceName {
            connection: connection.0,
            name: name.to_string(),
        }));
        if state.devices != self.state.devices {
            self.save(state)?;
            self.directory.log().tell(SpaceEvent::PairingChanged);
        }
        Ok(())
    }

    pub(crate) fn remove_own_device(&mut self, connection: ConnectionKey) -> io::Result<Removed> {
        if connection == self.connection {
            let text = "this computer cannot remove itself";
            return Err(io::Error::new(io::ErrorKind::InvalidInput, text));
        }
        let person = self.person().key();
        // It could still come with an invitation that it has not used.
        self.directory.lock().withdraw_own_invitations();
        self.keep_spaces()?;
        let mut done = Removed::default();
        for (key, own, state) in self.own_spaces() {
            let (lost, unknown) = lost_in(&state, &own, connection);
            if unknown {
                done.kept.push((key, Kept::Failed));
            }
            for device in lost {
                if state.home == device.0 {
                    done.kept.push((key, Kept::IsHome));
                    continue;
                }
                match self.govern(key.0, key.1, &Wish::RemoveDevice { person, device }) {
                    Ok(Decision::Saved { .. }) => done.spaces += 1,
                    Ok(_) => done.kept.push((key, Kept::Failed)),
                    Err(err) => {
                        eprintln!("frt-broker: removing a device: {err}");
                        done.kept.push((key, Kept::Failed));
                    }
                }
            }
        }
        if done.kept.is_empty() {
            self.name_device(connection, None)?;
        }
        Ok(done)
    }
}

/// The devices of the user in a space that are on this computer. The second value is true if there is none,
/// but one of which nobody knows yet where it is. It could be this one, so the user has to hear of it.
fn lost_in(
    state: &SpaceStateRecord,
    own: &[DeviceKey],
    connection: ConnectionKey,
) -> (Vec<DeviceKey>, bool) {
    let devices = state.devices.iter();
    let devices: Vec<_> = devices
        .filter(|device| own.contains(&DeviceKey(device.device)))
        .collect();
    let lost = devices
        .iter()
        .filter(|device| device.connection == Some(connection.0));
    let lost: Vec<_> = lost.map(|device| DeviceKey(device.device)).collect();
    let is_unknown = lost.is_empty() && devices.iter().any(|device| device.connection.is_none());
    (lost, is_unknown)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::DeviceRecord;

    #[test]
    fn a_computer_that_could_still_be_in_a_space_is_not_forgotten() {
        let device = |number: u8, connection: Option<u8>| DeviceRecord {
            device: [number; 32],
            connection: connection.map(|key| [key; 32]),
            connected: false,
            last_contact_ms: None,
        };
        let state = |devices| SpaceStateRecord {
            name: None,
            blocked: vec![],
            removed_by: None,
            home: [1; 32],
            own_last: 0,
            confirmed_through: 0,
            arrived_through: 0,
            refused: vec![],
            stopped: None,
            devices,
        };
        let own = [1, 2, 3].map(|number| DeviceKey([number; 32]));
        let lost = ConnectionKey([20; 32]);
        let found = |devices| lost_in(&state(devices), &own, lost);
        let two = DeviceKey([2; 32]);
        let here = device(2, Some(20));
        assert_eq!(found(vec![here.clone()]), (vec![two], false));
        // Another one that nobody knows does not matter once it was found.
        assert_eq!(found(vec![here, device(3, None)]), (vec![two], false));
        assert_eq!(found(vec![device(2, None)]), (vec![], true));
        assert_eq!(found(vec![device(2, Some(21))]), (vec![], false));
        // Somebody else is never meant.
        assert_eq!(
            found(vec![device(4, Some(20)), device(5, None)]),
            (vec![], false)
        );
    }
}
