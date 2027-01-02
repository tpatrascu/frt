//! What was deleted makes room for what comes next, so the files of a busy server do not grow
//! without end.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;

use frt_box::account::{AccountLimits, RegistrationPolicy};
use frt_box::{
    AccountSecret, ConnectionKey, ConnectionSecret, DoneOutcome, DoneRequest, PutOutcome,
    PutRequest, RegisterOutcome, Request, Response, SpaceList, SpaceTag, StreamId, StreamRef,
};
use frt_server::connlog::ConnLog;
use frt_server::disk::MailboxDisk;
use frt_server::engine::{NoopSink, ShelfEngine, ShelfEngineHandle};

mod program;
use program::Folder;

/// Together 480 MB.
const ROUNDS: u64 = 12;
const PIECES: u64 = 10;
const PIECE_BYTES: usize = 4_000_000;
/// The pieces of two rounds, the log and a part of what was deleted.
const MOST_BYTES: u64 = 240_000_000;

fn key(seed: u8) -> ConnectionKey {
    ConnectionSecret::from_seed([seed; 32]).public()
}

fn size(folder: &Path) -> u64 {
    let entries = std::fs::read_dir(folder).unwrap().flatten();
    let sizes = entries.map(|entry| match entry.metadata() {
        Ok(file) if file.is_dir() => size(&entry.path()),
        // The log can have ended meanwhile.
        file => file.map_or(0, |file| file.len()),
    });
    sizes.sum()
}

async fn call(engine: &ShelfEngine, caller: u8, request: Request) -> Response {
    let address: SocketAddr = "127.0.0.1:1".parse().unwrap();
    let output = engine.call(key(caller), address, request, 100, None).await;
    output.unwrap().response
}

#[tokio::test(flavor = "multi_thread")]
async fn deleted_pieces_make_room_for_new_ones() {
    let folder = Folder::new("space");
    let disk = MailboxDisk::open(&folder.join("mailbox")).unwrap();
    let log = ConnLog::open(&folder.join("connlog"), 1_000_000).unwrap();
    let policy = RegistrationPolicy::default();
    let server = ShelfEngineHandle::start(disk, log, policy, 256, Arc::new(NoopSink)).unwrap();
    let account = AccountSecret::from_seed([9; 32]);
    let limits = AccountLimits {
        max_bytes_per_device_hour: u64::MAX / 2,
        ..AccountLimits::default()
    };
    let added = server.engine.add_account(account.public(), None, limits);
    added.await.unwrap();
    let tag = SpaceTag([1; 32]);
    let list = SpaceList::sign(&account, tag, 1, vec![key(1), key(2)], None).unwrap();
    let answer = call(&server.engine, 1, Request::Register(list)).await;
    assert_eq!(answer, Response::Register(RegisterOutcome::Ok));

    let stream = StreamRef::numbered(StreamId::derive(tag, "log", &[1]));
    let mut largest = 0;
    for round in 0..ROUNDS {
        for number in round * PIECES + 1..=(round + 1) * PIECES {
            let request = PutRequest {
                tag,
                stream,
                number,
                bytes: vec![number as u8; PIECE_BYTES],
            };
            let answer = call(&server.engine, 1, Request::Put(request)).await;
            assert_eq!(answer, Response::Put(PutOutcome::Ok), "{number}");
        }
        let position = (round + 1) * PIECES;
        for device in [1, 2] {
            let request = Request::Done(DoneRequest { tag, position });
            let answer = call(&server.engine, device, request).await;
            assert_eq!(answer, Response::Done(DoneOutcome::Ok));
        }
        largest = largest.max(size(&folder.join("mailbox")));
    }
    println!("at most {largest} bytes");
    assert!(largest < MOST_BYTES, "{largest} bytes");

    server.shutdown().await;
}
