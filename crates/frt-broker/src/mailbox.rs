//! What a person signs for the server of a space: who may use it.
//!
//! The account on the server belongs to whoever has entered the server. Its seed is in the entry of the
//! log that names the server, sealed so that only this person can open it. So each of their
//! computers can sign, also one that has joined later, and nobody else can.
//!
//! A store that was taken over can ask for a list with any devices in it. All it gets with that is a
//! place on the server where this person may store something anyway. What is in the mailbox is
//! encrypted, and devices check each piece as if a stranger had brought it.

use std::fmt;

use frt_box::setup::SetupCode;
use frt_box::{AccountSecret, SpaceList};
use frt_sync::crypto::{ConnectionKey, PersonSecret, SpaceTag};
use frt_sync::server::{Purpose, SealedAccount, Server, ServerKey};

/// A code that cannot be used to enter a server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WrongCode {
    /// It is not the code of a server, or a part of it is missing.
    Unreadable,
    /// It has no address, too many, or one that is too long.
    Addresses,
}

impl fmt::Display for WrongCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            WrongCode::Unreadable => "this is not the code of a server",
            WrongCode::Addresses => "the code has no usable address",
        })
    }
}

impl std::error::Error for WrongCode {}

/// The server of this code, as everybody in the space gets to know it.
///
/// Without an account in the code, the person gets one at a server that lets everybody in. It is
/// another one at each server, so two of them cannot tell that it is the same person.
pub fn enter(person: &PersonSecret, code: &str) -> Result<Server, WrongCode> {
    let code = SetupCode::decode(code.trim()).map_err(|_| WrongCode::Unreadable)?;
    let account = match code.account_seed {
        Some(seed) => AccountSecret::from_seed(seed),
        None => AccountSecret::derive(&person.to_seed(), code.server_key),
    };
    let key = ServerKey(code.server_key.0);
    let account = SealedAccount::seal(person, key, &account.to_seed());
    let server = Server {
        key,
        addresses: code.addresses,
        purpose: Purpose::Mailbox,
        account: account.map_err(|_| WrongCode::Unreadable)?,
    };
    let is_usable = server.is_valid() && !server.addresses.is_empty();
    is_usable.then_some(server).ok_or(WrongCode::Addresses)
}

/// Whoever is in `connections` may use the mailbox of the space with the name `tag`. `None` if the
/// account belongs to somebody else. The server takes a list only if its time is later than that of the
/// last one.
pub fn sign_list(
    person: &PersonSecret,
    server: &Server,
    tag: SpaceTag,
    replaces: Option<SpaceTag>,
    connections: &[ConnectionKey],
    now_ms: u64,
) -> Option<SpaceList> {
    let account = AccountSecret::from_seed(server.account.open(person, server.key)?);
    let keys = connections.iter().map(|key| frt_box::ConnectionKey(key.0));
    let name = |tag: SpaceTag| frt_box::SpaceTag(tag.0);
    SpaceList::sign(
        &account,
        name(tag),
        now_ms,
        keys.collect(),
        replaces.map(name),
    )
    .ok()
}

#[cfg(test)]
mod tests {
    use frt_box::ServerSecret;

    use super::*;

    fn code(account_seed: Option<[u8; 32]>, addresses: &[&str]) -> String {
        let code = SetupCode {
            server_key: ServerSecret::from_seed([1; 32]).public(),
            addresses: addresses.iter().map(ToString::to_string).collect(),
            account_seed,
        };
        code.encode().unwrap()
    }

    fn sign(person: &PersonSecret, server: &Server) -> Option<SpaceList> {
        let key = frt_sync::crypto::ConnectionSecret::from_seed([5; 32]).public();
        sign_list(person, server, SpaceTag([2; 32]), None, &[key], 1)
    }

    #[test]
    fn only_the_person_who_entered_the_server_can_sign_lists() {
        let [ana, bob] = [3, 4].map(|seed| PersonSecret::from_seed([seed; 32]));
        let server = enter(&ana, &code(Some([7; 32]), &["192.0.2.1:4433"])).unwrap();
        let list = sign(&ana, &server).unwrap();
        assert_eq!(list.account, AccountSecret::from_seed([7; 32]).public());
        assert!(list.verify().is_ok());
        assert_eq!(sign(&bob, &server), None);
        // The server lets everybody in.
        let text = code(None, &["192.0.2.1:4433"]);
        let accounts = [&ana, &bob].map(|person| {
            let server = enter(person, &text).unwrap();
            sign(person, &server).unwrap().account
        });
        assert_ne!(accounts[0], accounts[1]);
    }

    #[test]
    fn a_code_without_a_usable_address_is_refused() {
        let ana = PersonSecret::from_seed([3; 32]);
        assert_eq!(enter(&ana, "frt-server-1:AAAA"), Err(WrongCode::Unreadable));
        assert_eq!(enter(&ana, &code(None, &[])), Err(WrongCode::Addresses));
        for wrong in ["192.0.2.1", "a b:1", "192.0.2.1:0"] {
            let server = enter(&ana, &code(None, &[wrong]));
            assert_eq!(server, Err(WrongCode::Addresses), "{wrong}");
        }
    }
}
