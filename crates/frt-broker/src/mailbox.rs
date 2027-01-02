//! What a person signs for the server of a space: who may use it.
//!
//! Every owner of the space can sign, on each of their computers. They all have the same key for that. It
//! is in the log, once for each owner, and only they can open it. The account at the server lets this key
//! sign, and then nobody needs the secret key of the account anymore. If somebody who has the key is no
//! longer an owner, [another one](change_signers) replaces it, and the server refuses the old one.
//!
//! A store that was taken over can ask for a list with any devices in it, and can have the key given to
//! anybody. All it gets with that is a place on the server where the space may store something anyway, or
//! that the server helps nobody. What is in the mailbox is encrypted, and devices check each piece as if
//! a stranger had brought it.

use std::fmt;

use frt_box::setup::SetupCode;
use frt_box::{AccountKey, AccountSecret, NextSigner, Signature, SpaceList};
use frt_sync::crypto::{self, ConnectionKey, PersonKey, PersonSecret, SpaceTag};
use frt_sync::decide::Wish;
use frt_sync::server::{MAX_COPIES, Purpose, SealedKey, Server, ServerKey, SignerLink};

/// A code that cannot be used to enter a server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WrongCode {
    /// It is not the code of a server, or a part of it is missing.
    Unreadable,
    /// It has no address, too many, or one that is too long.
    Addresses,
    /// This computer could not make a key.
    NoKey,
}

impl fmt::Display for WrongCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            WrongCode::Unreadable => "this is not the code of a server",
            WrongCode::Addresses => "the code has no usable address",
            WrongCode::NoKey => "this computer could not make a key",
        })
    }
}

impl std::error::Error for WrongCode {}

fn link(next: NextSigner) -> SignerLink {
    SignerLink {
        key: next.key.0,
        sig: crypto::Signature(next.sig.0),
    }
}

/// The server of this code, as everybody in the space gets to know it. This person can sign, and so can
/// these other owners. The space will see to it that nobody is missing, but perhaps this computer is off
/// by then.
///
/// Both seeds have to be new random numbers. Without an account in the code, the space gets one of its own
/// at a server that lets everybody in. Two servers cannot tell that it is the same person or space.
pub fn enter(
    person: PersonKey,
    owners: &[PersonKey],
    code: &str,
    account_seed: [u8; 32],
    signer_seed: [u8; 32],
) -> Result<Server, WrongCode> {
    let code = SetupCode::decode(code.trim()).map_err(|_| WrongCode::Unreadable)?;
    let account = AccountSecret::from_seed(code.account_seed.unwrap_or(account_seed));
    let key = ServerKey(code.server_key.0);
    let first = AccountSecret::from_seed(signer_seed).public();
    let others = owners.iter().filter(|&&owner| owner != person);
    let all = [&person].into_iter().chain(others).take(MAX_COPIES);
    let copies = all.map(|&owner| Some((owner, SealedKey::seal(owner, key, &signer_seed).ok()?)));
    let copies = copies.collect::<Option<_>>().ok_or(WrongCode::NoKey)?;
    let server = Server {
        key,
        addresses: code.addresses,
        purpose: Purpose::Mailbox,
        account: account.public().0,
        signers: vec![link(NextSigner::first(&account, first))],
        copies,
    };
    let is_usable = server.is_valid() && !server.addresses.is_empty();
    is_usable.then_some(server).ok_or(WrongCode::Addresses)
}

/// The key that signs now, if this person has it.
fn signer(person: &PersonSecret, server: &Server) -> Option<AccountSecret> {
    let copy = server.copies.get(&person.public())?;
    let secret = AccountSecret::from_seed(copy.open(person, server.key)?);
    (secret.public().0 == server.signer()).then_some(secret)
}

/// Give the key to these owners, or a new one from the seed `next`, which replaces it. `None` if this
/// person does not have the key.
pub fn change_signers(
    person: &PersonSecret,
    server: &Server,
    next: Option<[u8; 32]>,
    owners: &[PersonKey],
) -> Option<Wish> {
    let now = signer(person, server)?;
    let seed = next.unwrap_or(now.to_seed());
    let copies = (owners.iter()).map(|&owner| {
        let copy = SealedKey::seal(owner, server.key, &seed).ok()?;
        Some((owner, copy))
    });
    Some(Wish::SetSigners {
        base: server.signer(),
        next: next.map(|seed| {
            let key = AccountSecret::from_seed(seed).public();
            link(NextSigner::after(&now, key))
        }),
        copies: copies.collect::<Option<_>>()?,
    })
}

/// Whoever is in `connections` may use the mailbox of the space that the server knows as `tag`. `None` if
/// this person cannot sign. With `adds_only`, the server takes nobody off the list that it has for this
/// name. It takes a list only if its number is higher than that of the last one.
pub fn sign_list(
    person: &PersonSecret,
    server: &Server,
    tag: SpaceTag,
    replaces: Option<SpaceTag>,
    connections: &[ConnectionKey],
    adds_only: bool,
    number: u64,
) -> Option<SpaceList> {
    let signers = server.signers.iter().map(|link| NextSigner {
        key: AccountKey(link.key),
        sig: Signature(link.sig.0),
    });
    let keys = connections.iter().map(|key| frt_box::ConnectionKey(key.0));
    let name = |tag: SpaceTag| frt_box::SpaceTag(tag.0);
    let list = SpaceList::sign_as(
        AccountKey(server.account),
        signers.collect(),
        &signer(person, server)?,
        name(tag),
        number,
        keys.collect(),
        replaces.map(name),
        adds_only,
    );
    list.ok()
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
        sign_list(person, server, SpaceTag([2; 32]), None, &[key], false, 1)
    }

    fn entered(person: &PersonSecret, code: &str) -> Result<Server, WrongCode> {
        enter(person.public(), &[], code, [8; 32], [9; 32])
    }

    /// What the log makes of it.
    fn decided(server: &Server, wish: Option<Wish>) -> Server {
        let Some(Wish::SetSigners { base, next, copies }) = wish else {
            panic!("{wish:?}");
        };
        assert_eq!(base, server.signer());
        let mut server = server.clone();
        match next {
            Some(next) => {
                server.signers.push(next);
                server.copies = copies;
            }
            None => server.copies.extend(copies),
        }
        server
    }

    #[test]
    fn whoever_has_the_key_can_sign_and_give_it_to_others() {
        let [ana, bob, eva] = [3, 4, 5].map(|seed| PersonSecret::from_seed([seed; 32]));
        let server = entered(&ana, &code(Some([7; 32]), &["192.0.2.1:4433"])).unwrap();
        let account = AccountSecret::from_seed([7; 32]).public();
        let can_sign = |server: &Server| {
            [&ana, &bob, &eva].map(|person| {
                let list = sign(person, server);
                list.is_some_and(|list| list.verify().is_ok() && list.account == account)
            })
        };
        assert_eq!(can_sign(&server), [true, false, false]);
        assert_eq!(change_signers(&bob, &server, None, &[bob.public()]), None);
        // Whoever is an owner already gets it at once.
        let text = code(Some([7; 32]), &["192.0.2.1:4433"]);
        let owners = [&eva, &ana].map(PersonSecret::public);
        let server_of_two = enter(ana.public(), &owners, &text, [8; 32], [9; 32]).unwrap();
        assert_eq!(can_sign(&server_of_two), [true, false, true]);

        let both = decided(
            &server,
            change_signers(&ana, &server, None, &[bob.public()]),
        );
        assert_eq!(can_sign(&both), [true, true, false]);
        // Now Bob and Eva are the owners.
        let owners = [bob.public(), eva.public()];
        let next = decided(&both, change_signers(&bob, &both, Some([11; 32]), &owners));
        assert_eq!(can_sign(&next), [false, true, true]);
        let last = decided(&next, change_signers(&eva, &next, Some([12; 32]), &owners));
        assert_eq!(can_sign(&last), [false, true, true]);

        // Somebody was given something else.
        let mut wrong = last.clone();
        wrong
            .copies
            .insert(bob.public(), both.copies[&bob.public()]);
        assert_eq!(can_sign(&wrong), [false, false, true]);
    }

    /// The server lets everybody in.
    #[test]
    fn each_space_has_an_account_of_its_own() {
        let ana = PersonSecret::from_seed([3; 32]);
        let text = code(None, &["192.0.2.1:4433"]);
        let accounts = [1, 2].map(|seed| {
            let server = enter(ana.public(), &[], &text, [seed; 32], [9; 32]).unwrap();
            let list = sign(&ana, &server).unwrap();
            assert!(list.verify().is_ok());
            list.account
        });
        assert_ne!(accounts[0], accounts[1]);
    }

    #[test]
    fn a_code_without_a_usable_address_is_refused() {
        let ana = PersonSecret::from_seed([3; 32]);
        assert_eq!(
            entered(&ana, "frt-server-1:AAAA"),
            Err(WrongCode::Unreadable)
        );
        assert_eq!(entered(&ana, &code(None, &[])), Err(WrongCode::Addresses));
        for wrong in ["192.0.2.1", "a b:1", "192.0.2.1:0"] {
            let server = entered(&ana, &code(None, &[wrong]));
            assert_eq!(server, Err(WrongCode::Addresses), "{wrong}");
        }
    }
}
