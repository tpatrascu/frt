//! `frt-server check`: does a server work, seen from the computer where this runs?
//!
//! It does what two devices do. It registers a space of its own, one device brings a piece, the
//! other one collects it, and then the space is removed again.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use frt_box::{
    AccountSecret, ConnectionSecret, DoneOutcome, GetOutcome, HelloOutcome, ListOutcome,
    PutOutcome, RegisterOutcome, SpaceList, SpaceTag, StreamId, StreamRef,
};

use crate::client::MailboxClient;
use crate::setup::SetupCode;

const CONNECT_TIME: Duration = Duration::from_secs(10);
const CALLS_TIME: Duration = Duration::from_secs(30);
const PIECE_BYTES: usize = 1_000;

/// The space of the check is the same for each check of an account. Otherwise each one would leave
/// the note behind that its space is gone.
const DOMAIN_CHECK_TAG: &str = "frt v1 server check space";

/// Runs the check and calls `done` after each step, with what has worked.
pub async fn check(code: &SetupCode, mut done: impl FnMut(&str)) -> Result<(), String> {
    let account = code
        .account_secret()
        .ok_or("this code has no account, so the check cannot register a space")?;

    let (address, owner) = connect_any(code).await?;
    done(&format!("connected to {address}, and it has the right key"));

    let result = tokio::time::timeout(
        CALLS_TIME,
        calls(code, &account, address, &owner, &mut done),
    )
    .await
    .unwrap_or_else(|_| Err(format!("no answer within {} s", CALLS_TIME.as_secs())));
    owner.close().await;
    result
}

/// The first address of the code that answers.
async fn connect_any(code: &SetupCode) -> Result<(std::net::SocketAddr, MailboxClient), String> {
    let mut problems = Vec::new();
    for text in &code.addresses {
        let found = match tokio::net::lookup_host(text.as_str()).await {
            Ok(found) => found.collect::<Vec<_>>(),
            Err(e) => {
                problems.push(format!("{text}: {e}"));
                continue;
            }
        };
        for address in found {
            match connect(code, address, &new_device()?).await {
                Ok(client) => return Ok((address, client)),
                Err(e) => problems.push(format!("{address}: {e}")),
            }
        }
    }
    if problems.is_empty() {
        problems.push("the code has no address".into());
    }
    Err(format!("cannot reach the server. {}", problems.join(". ")))
}

async fn connect(
    code: &SetupCode,
    address: std::net::SocketAddr,
    device: &ConnectionSecret,
) -> Result<MailboxClient, String> {
    tokio::time::timeout(
        CONNECT_TIME,
        MailboxClient::connect(device, code.server_key, address),
    )
    .await
    .unwrap_or_else(|_| Err(format!("no answer within {} s", CONNECT_TIME.as_secs())))
}

fn new_device() -> Result<ConnectionSecret, String> {
    ConnectionSecret::generate().map_err(|e| e.to_string())
}

async fn calls(
    code: &SetupCode,
    account: &AccountSecret,
    address: std::net::SocketAddr,
    owner: &MailboxClient,
    done: &mut impl FnMut(&str),
) -> Result<(), String> {
    let tag = SpaceTag(blake3::derive_key(DOMAIN_CHECK_TAG, &account.to_seed()));
    // A list has to have a higher number than the one before, also than that of an earlier check.
    let number = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_millis() as u64;
    let (ana, bob) = (new_device()?, new_device()?);
    let list =
        |number, keys| SpaceList::sign(account, tag, number, keys, None).map_err(|e| e.to_string());

    // `owner` is not on the list, because the server ends the connections of devices that are taken
    // off, and the answer could be lost with them.
    match owner
        .register(list(number, vec![ana.public(), bob.public()])?)
        .await?
    {
        RegisterOutcome::Ok | RegisterOutcome::Added => done("registered a space"),
        // The second is only for lists with another name before them.
        RegisterOutcome::Refused | RegisterOutcome::Unlisted | RegisterOutcome::Outdated(_) => {
            return Err(
                "the server does not accept the account. Was it removed, or is another check \
                 running?"
                    .into(),
            );
        }
        RegisterOutcome::LimitReached => {
            return Err("the account already has as many spaces as it may".into());
        }
    }
    let piece = send_and_collect(code, address, tag, &ana, &bob, done).await;
    let removed = owner.register(list(number + 1, Vec::new())?).await?;
    piece?;
    if removed != RegisterOutcome::Ok {
        return Err(format!("the space could not be removed: {removed:?}"));
    }
    done("removed the space");
    Ok(())
}

async fn send_and_collect(
    code: &SetupCode,
    address: std::net::SocketAddr,
    tag: SpaceTag,
    ana: &ConnectionSecret,
    bob: &ConnectionSecret,
    done: &mut impl FnMut(&str),
) -> Result<(), String> {
    let stream = StreamRef::numbered(StreamId::derive(tag, "check", &[]));
    let mut bytes = vec![0u8; PIECE_BYTES];
    getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;

    let sender = connect(code, address, ana).await?;
    match sender.put(tag, stream, 1, bytes.clone()).await? {
        PutOutcome::Ok => done("the first device has brought a change and is gone"),
        other => return Err(format!("the server did not take the change: {other:?}")),
    }
    confirm(&sender, tag, stream).await?;
    sender.close().await;

    let receiver = connect(code, address, bob).await?;
    let HelloOutcome::Welcome { your_addr, .. } = receiver.hello(tag).await? else {
        return Err("the server does not know the second device".into());
    };
    match receiver.get(tag, stream, 1, 1_000_000).await? {
        GetOutcome::Pieces(pieces) if pieces.len() == 1 && pieces[0].bytes == bytes => {
            done(&format!(
                "the second device has collected it. The server sees it at {your_addr}"
            ));
        }
        other => return Err(format!("the second device got something else: {other:?}")),
    }
    confirm(&receiver, tag, stream).await?;
    receiver.close().await;
    Ok(())
}

/// The device has the only piece there is.
async fn confirm(device: &MailboxClient, tag: SpaceTag, stream: StreamRef) -> Result<(), String> {
    let listed = device.list(tag, vec![(stream, 1)]).await?;
    let ListOutcome::Streams { position, .. } = listed else {
        return Err("the server has forgotten a device".into());
    };
    match device.done(tag, position).await? {
        DoneOutcome::Ok => Ok(()),
        other => Err(format!(
            "the server did not take the confirmation: {other:?}"
        )),
    }
}
