//! One confirmation can be the last one for very many pieces. The server deletes them in portions, and
//! everybody else is served meanwhile.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use frt_box::account::{AccountLimits, RegistrationPolicy};
use frt_box::shelf::{DiskOp, DoneRecord, PieceRecord, Shelf};
use frt_box::{
    AccountSecret, ConnectionKey, ConnectionSecret, DoneOutcome, DoneRequest, PutOutcome,
    PutRequest, RegisterOutcome, Request, Response, SpaceList, SpaceTag, StreamId, StreamRef,
};
use frt_server::connlog::ConnLog;
use frt_server::disk::MailboxDisk;
use frt_server::engine::{NoopSink, ShelfEngine, ShelfEngineHandle, now_ms};

mod program;
use program::Folder;

const PIECES: u64 = if cfg!(debug_assertions) {
    10_000
} else {
    50_000
};

fn key(seed: u8) -> ConnectionKey {
    ConnectionSecret::from_seed([seed; 32]).public()
}

fn start(folder: &Folder) -> ShelfEngineHandle {
    let disk = MailboxDisk::open(&folder.join("mailbox")).unwrap();
    let log = ConnLog::open(&folder.join("connlog"), 1_000_000).unwrap();
    let policy = RegistrationPolicy::default();
    ShelfEngineHandle::start(disk, log, policy, 1_000, Arc::new(NoopSink)).unwrap()
}

async fn call(engine: &ShelfEngine, caller: ConnectionKey, request: Request) -> Response {
    let address: SocketAddr = "127.0.0.1:1".parse().unwrap();
    let output = engine.call(caller, address, request, 100, None).await;
    output.unwrap().response
}

/// Ana and Bob share a space with [`PIECES`] pieces, and only Bob has not confirmed them. Eva and Dan
/// have another account.
fn fill(folder: &Folder) -> (SpaceTag, SpaceTag) {
    let (team, other) = (SpaceTag([1; 32]), SpaceTag([2; 32]));
    let mut shelf = Shelf::default();
    let mut ops = Vec::new();
    for (seed, tag, devices) in [(1, team, [1, 2]), (2, other, [3, 4])] {
        let account = AccountSecret::from_seed([seed; 32]);
        let limits = AccountLimits::default();
        ops.extend(
            shelf
                .add_account(account.public(), None, limits, 1)
                .unwrap(),
        );
        let list = SpaceList::sign(&account, tag, 1, devices.map(key).to_vec(), None).unwrap();
        let registered = shelf.register(list, 1);
        assert_eq!(registered.outcome, RegisterOutcome::Ok);
        ops.extend(registered.disk_ops);
    }
    let stream = StreamRef::numbered(StreamId::derive(team, "log", &[1]));
    let bytes = vec![7; 1_000];
    let hash = *blake3::hash(&bytes).as_bytes();
    ops.extend((1..=PIECES).map(|number| {
        let piece = PieceRecord {
            tag: team,
            stream,
            number,
            sender: key(1),
            size: 1_000,
            hash,
            stored_at_ms: now_ms(),
            insert_seq: number,
            position: number,
        };
        DiskOp::PutPiece(piece, bytes.clone())
    }));
    ops.push(DiskOp::PutDone(DoneRecord {
        tag: team,
        device: key(1),
        position: PIECES,
    }));
    let mut disk = MailboxDisk::open(&folder.join("mailbox")).unwrap();
    for ops in ops.chunks(5_000) {
        disk.commit_ops(ops).unwrap();
    }
    (team, other)
}

#[tokio::test(flavor = "multi_thread")]
async fn others_are_served_while_many_pieces_are_deleted() {
    let folder = Folder::new("leftovers");
    let (team, other) = fill(&folder);
    let server = start(&folder);
    let engine = server.engine.clone();
    assert_eq!(engine.stats().await.unwrap().total_pieces as u64, PIECES);

    let stream = StreamRef::numbered(StreamId::derive(other, "log", &[1]));
    let mut number = 0;
    let mut put = async || {
        number += 1;
        let bytes = vec![number as u8; 1_000];
        let request = PutRequest {
            tag: other,
            stream,
            number,
            bytes,
        };
        let begin = Instant::now();
        let answer = call(&engine, key(3), Request::Put(request)).await;
        assert_eq!(answer, Response::Put(PutOutcome::Ok));
        begin.elapsed()
    };
    let mut alone = Vec::new();
    for _ in 0..50 {
        alone.push(put().await);
    }
    alone.sort();

    let begin = Instant::now();
    let done = Request::Done(DoneRequest {
        tag: team,
        position: PIECES,
    });
    let answer = call(&engine, key(2), done.clone()).await;
    assert_eq!(answer, Response::Done(DoneOutcome::Ok));
    let confirmed = begin.elapsed();
    let mut meanwhile = Vec::new();
    while engine.stats().await.unwrap().total_pieces > alone.len() + meanwhile.len() {
        meanwhile.push(put().await);
    }
    let all = begin.elapsed();
    meanwhile.sort();
    let half = meanwhile.get(meanwhile.len() / 2).copied();
    let longest = meanwhile.last();
    println!(
        "{PIECES} pieces gone after {all:?}, confirmed after {confirmed:?}. Meanwhile, somebody else \
         was served {} times: half within {half:?}, all within {longest:?}. Alone: {:?} and {:?}",
        meanwhile.len(),
        alone[alone.len() / 2],
        alone[alone.len() - 1],
    );
    // In one step, somebody else would be served once, after all of it.
    assert!(meanwhile.len() >= 5);
    // The disk may be slow once, so neither the longest counts nor a small part of the time.
    assert!(confirmed < all / 2 && half.unwrap() < all / 4);
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_was_stopped_deletes_the_rest_after_its_start() {
    let folder = Folder::new("rest");
    let (team, _) = fill(&folder);
    let server = start(&folder);
    let done = Request::Done(DoneRequest {
        tag: team,
        position: PIECES,
    });
    let answer = call(&server.engine, key(2), done).await;
    assert_eq!(answer, Response::Done(DoneOutcome::Ok));
    server.shutdown().await;

    let left = MailboxDisk::open(&folder.join("mailbox"))
        .unwrap()
        .load_records()
        .unwrap()
        .2
        .len();
    assert!(left > 0 && (left as u64) < PIECES, "{left}");
    // Nobody asks for anything.
    let server = start(&folder);
    let begin = Instant::now();
    while server.engine.stats().await.unwrap().total_pieces > 0 {
        assert!(begin.elapsed() < Duration::from_secs(60));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    server.shutdown().await;
}
