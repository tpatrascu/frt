//! What the server stores may be far larger than the memory of the computer. A test of its own,
//! because it counts the memory of the whole process.

use std::alloc::{GlobalAlloc, Layout, System};
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use frt_box::account::{AccountLimits, RegistrationPolicy};
use frt_box::{
    AccountSecret, ConnectionKey, ConnectionSecret, GetOutcome, GetRequest, MAX_GET_BYTES, Piece,
    PutOutcome, PutRequest, RegisterOutcome, Request, Response, SpaceList, SpaceTag, StreamId,
    StreamRef,
};
use frt_server::connlog::ConnLog;
use frt_server::disk::MailboxDisk;
use frt_server::engine::{NoopSink, ShelfEngine, ShelfEngineHandle};

mod program;
use program::Folder;

const PIECES: u64 = 60;
const PIECE_BYTES: usize = 4_000_000;
/// The pieces have 240 MB.
const MOST_BYTES: usize = 64 << 20;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

struct Counting;

// SAFETY: everything is passed on to the allocator of the system.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let live = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
        PEAK.fetch_max(live, Ordering::Relaxed);
        // SAFETY: the caller keeps the promises.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        // SAFETY: the caller keeps the promises.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn key(seed: u8) -> ConnectionKey {
    ConnectionSecret::from_seed([seed; 32]).public()
}

fn start(folder: &Folder) -> ShelfEngineHandle {
    let disk = MailboxDisk::open(&folder.join("mailbox")).unwrap();
    let log = ConnLog::open(&folder.join("connlog"), 1_000_000).unwrap();
    let policy = RegistrationPolicy::default();
    ShelfEngineHandle::start(disk, log, policy, 16, Arc::new(NoopSink)).unwrap()
}

async fn call(engine: &ShelfEngine, caller: u8, request: Request) -> Response {
    let address: SocketAddr = "127.0.0.1:1".parse().unwrap();
    let output = engine.call(key(caller), address, request, 100, None).await;
    output.unwrap().response
}

fn contents(number: u64) -> Vec<u8> {
    vec![number as u8; PIECE_BYTES]
}

fn check_memory(what: &str) {
    let peak = PEAK.load(Ordering::Relaxed);
    println!("{what}: {peak} bytes");
    assert!(peak < MOST_BYTES, "{what}: {peak} bytes");
}

#[tokio::test(flavor = "multi_thread")]
async fn stored_pieces_take_no_memory() {
    let folder = Folder::new("memory");
    let server = start(&folder);
    let account = AccountSecret::from_seed([9; 32]);
    let limits = AccountLimits {
        max_bytes_per_device_hour: u64::MAX / 2,
        ..AccountLimits::default()
    };
    let added = server.engine.add_account(account.public(), None, limits);
    added.await.unwrap();
    let (old, new) = (SpaceTag([1; 32]), SpaceTag([2; 32]));
    let register = |tag, number, before| {
        let keys = vec![key(1), key(2)];
        Request::Register(SpaceList::sign(&account, tag, number, keys, before).unwrap())
    };
    let answer = call(&server.engine, 1, register(old, 1, None)).await;
    assert_eq!(answer, Response::Register(RegisterOutcome::Ok));

    let stream = StreamRef::numbered(StreamId::derive(old, "log", &[1]));
    let put = |tag, number| {
        Request::Put(PutRequest {
            tag,
            stream,
            number,
            bytes: contents(number),
        })
    };
    for number in 1..=PIECES {
        let answer = call(&server.engine, 1, put(old, number)).await;
        assert_eq!(answer, Response::Put(PutOutcome::Ok), "{number}");
    }
    // The same piece again is still recognized.
    let answer = call(&server.engine, 1, put(old, 1)).await;
    assert_eq!(answer, Response::Put(PutOutcome::Ok));
    let stats = server.engine.stats().await.unwrap();
    assert_eq!(stats.total_bytes_used, PIECES * PIECE_BYTES as u64);
    check_memory("storing");
    server.shutdown().await;

    PEAK.store(LIVE.load(Ordering::Relaxed), Ordering::Relaxed);
    let server = start(&folder);
    let stats = server.engine.stats().await.unwrap();
    assert_eq!(stats.total_bytes_used, PIECES * PIECE_BYTES as u64);
    let get = |tag, from| {
        Request::Get(GetRequest {
            tag,
            stream,
            from,
            max_bytes: MAX_GET_BYTES as u32,
        })
    };
    let mut from = 1;
    while from <= PIECES {
        let answer = call(&server.engine, 2, get(old, from)).await;
        let Response::Get(GetOutcome::Pieces(pieces)) = answer else {
            panic!("no pieces");
        };
        assert!(!pieces.is_empty());
        for piece in pieces {
            assert_eq!(piece.number, from);
            assert!(piece.bytes == contents(from), "{from}");
            from += 1;
        }
    }
    check_memory("starting and fetching");

    // The first call with the next name changes something, so the writer answers this one.
    let answer = call(&server.engine, 1, register(new, 2, Some(old))).await;
    assert_eq!(answer, Response::Register(RegisterOutcome::Ok));
    let answer = call(&server.engine, 1, put(new, 7)).await;
    assert_eq!(answer, Response::Put(PutOutcome::Ok));
    let piece = Piece {
        number: 7,
        bytes: contents(7),
    };
    let answer = call(&server.engine, 2, get(new, 1)).await;
    assert!(answer == Response::Get(GetOutcome::Pieces(vec![piece])));
    server.shutdown().await;
}
