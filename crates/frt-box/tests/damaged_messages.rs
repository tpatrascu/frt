//! Counting-allocator and canonicality check across 1,000,000 damaged mailbox wire messages.
//!
//! Verifies the Phase A exit check:
//! - 1,000,000 damaged, mutated, truncated, length-bombed, and random messages cause no crash.
//! - Peak memory during decode never exceeds `6 * input.len()` (or wire bounds).
//! - Every accepted message re-encodes byte-for-byte identically to the input (canonicality).

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use frt_box::account::{AccountLimits, AccountSecret, ConnectionSecret, SpaceList};
use frt_box::message::{
    CreateAccountOutcome, CreateAccountRequest, DoneOutcome, DoneRequest, GetOutcome, GetRequest,
    HelloOutcome, HelloRequest, ListOutcome, ListRequest, MAX_WIRE_REQUEST_BYTES,
    MAX_WIRE_RESPONSE_BYTES, Malformed, News, NewsPiece, Piece, PutOutcome, PutRequest,
    RegisterOutcome, Request, Response, StreamRange,
};
use frt_box::{SpaceTag, StreamId, StreamRef};

struct Counting;

#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[derive(Debug, Clone, Copy, Default)]
struct Usage {
    current: isize,
    peak: isize,
    largest: usize,
}

thread_local! {
    static USAGE: Cell<Usage> = const { Cell::new(Usage { current: 0, peak: 0, largest: 0 }) };
}

fn measure<T>(run: impl FnOnce() -> T) -> (T, Usage) {
    let before = USAGE.replace(Usage::default());
    let result = run();
    let usage = USAGE.get();
    USAGE.set(Usage {
        current: before.current + usage.current,
        peak: before.peak.max(before.current + usage.peak),
        largest: before.largest.max(usage.largest),
    });
    (result, usage)
}

// SAFETY: forwards to `System` unchanged without allocating inside the allocator.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let mut usage = USAGE.get();
        usage.current += layout.size() as isize;
        usage.peak = usage.peak.max(usage.current);
        usage.largest = usage.largest.max(layout.size());
        USAGE.set(usage);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let mut usage = USAGE.get();
        usage.current -= layout.size() as isize;
        USAGE.set(usage);
        unsafe { System.dealloc(ptr, layout) }
    }
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, end: usize) -> usize {
        (self.next() % end as u64) as usize
    }
}

fn seed_requests() -> Vec<Vec<u8>> {
    let acct = AccountSecret::from_seed([1; 32]);
    let k1 = ConnectionSecret::from_seed([2; 32]).public();
    let k2 = ConnectionSecret::from_seed([3; 32]).public();
    let k3 = ConnectionSecret::from_seed([4; 32]).public();
    let tag = SpaceTag([0x11; 32]);
    let old = SpaceTag([0x22; 32]);
    let s1 = StreamRef::numbered(StreamId::derive(tag, "env", &[1]));
    let s2 = StreamRef::latest(StreamId::derive(tag, "contacts", &[2]));
    let s3 = StreamRef::for_device(StreamId::derive(tag, "wrap", &[3]), k1);
    let mut have = vec![(s1, 0), (s2, 12), (s3, 1)];
    have.sort_by_key(|(s, _)| *s);
    vec![
        Request::CreateAccount(CreateAccountRequest {
            account_key: acct.public(),
            contact: None,
        })
        .encode(),
        Request::CreateAccount(CreateAccountRequest {
            account_key: acct.public(),
            contact: Some("admin@example.org".into()),
        })
        .encode(),
        Request::Register(SpaceList::sign(&acct, tag, 1, vec![k1, k2, k3], None).unwrap()).encode(),
        Request::Register(SpaceList::sign(&acct, tag, 2, vec![k1, k3], Some(old)).unwrap())
            .encode(),
        Request::Hello(HelloRequest { tag }).encode(),
        Request::List(ListRequest { tag, have: vec![] }).encode(),
        Request::List(ListRequest { tag, have }).encode(),
        Request::Put(PutRequest {
            tag,
            stream: s1,
            number: 18,
            bytes: vec![0xab; 64],
        })
        .encode(),
        Request::Put(PutRequest {
            tag,
            stream: s3,
            number: 2,
            bytes: vec![0xcd; 32],
        })
        .encode(),
        Request::Get(GetRequest {
            tag,
            stream: s1,
            from: 1,
            max_bytes: 65_536,
        })
        .encode(),
        Request::Done(DoneRequest { tag, position: 99 }).encode(),
    ]
}

fn seed_responses() -> Vec<Vec<u8>> {
    let k1 = ConnectionSecret::from_seed([2; 32]).public();
    let tag = SpaceTag([0x11; 32]);
    let s1 = StreamRef::numbered(StreamId::derive(tag, "env", &[1]));
    let s2 = StreamRef::latest(StreamId::derive(tag, "contacts", &[2]));
    let s3 = StreamRef::for_device(StreamId::derive(tag, "wrap", &[3]), k1);
    let mut ranges = vec![
        StreamRange {
            stream: s1,
            first: 3,
            last: 18,
        },
        StreamRange {
            stream: s2,
            first: 1,
            last: 1,
        },
        StreamRange {
            stream: s3,
            first: 2,
            last: 2,
        },
    ];
    ranges.sort_by_key(|r| r.stream);
    vec![
        Response::CreateAccount(CreateAccountOutcome::Ok).encode(),
        Response::CreateAccount(CreateAccountOutcome::Refused).encode(),
        Response::CreateAccount(CreateAccountOutcome::LimitReached).encode(),
        Response::Register(RegisterOutcome::Ok).encode(),
        Response::Register(RegisterOutcome::Refused).encode(),
        Response::Register(RegisterOutcome::LimitReached).encode(),
        Response::Register(RegisterOutcome::Added).encode(),
        Response::Register(RegisterOutcome::Unlisted).encode(),
        Response::Hello(HelloOutcome::Unknown).encode(),
        Response::Hello(HelloOutcome::Welcome {
            your_addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 10)), 4433),
            limits: AccountLimits::default().space_limits(),
            used_bytes: 0,
            began_ms: 1_700,
        })
        .encode(),
        Response::Hello(HelloOutcome::Welcome {
            your_addr: SocketAddr::new(
                IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 5)),
                4433,
            ),
            limits: AccountLimits::open_registration().space_limits(),
            used_bytes: 12_345,
            began_ms: 1_700,
        })
        .encode(),
        Response::List(ListOutcome::Unknown).encode(),
        Response::List(ListOutcome::Streams {
            position: 0,
            streams: vec![],
        })
        .encode(),
        Response::List(ListOutcome::Streams {
            position: 99,
            streams: ranges,
        })
        .encode(),
        Response::Put(PutOutcome::Ok).encode(),
        Response::Put(PutOutcome::Full).encode(),
        Response::Put(PutOutcome::TooLarge).encode(),
        Response::Put(PutOutcome::RateLimited).encode(),
        Response::Put(PutOutcome::Refused).encode(),
        Response::Put(PutOutcome::Unknown).encode(),
        Response::Get(GetOutcome::Unknown).encode(),
        Response::Get(GetOutcome::Pieces(vec![])).encode(),
        Response::Get(GetOutcome::Pieces(vec![
            Piece {
                number: 1,
                bytes: vec![1, 2, 3, 4],
            },
            Piece {
                number: 1,
                bytes: vec![5, 6],
            },
            Piece {
                number: 2,
                bytes: vec![7; 32],
            },
        ]))
        .encode(),
        Response::Done(DoneOutcome::Ok).encode(),
        Response::Done(DoneOutcome::Refused).encode(),
        Response::Done(DoneOutcome::Unknown).encode(),
        Response::News(News::Behind { tag }).encode(),
        Response::News(News::Pieces {
            tag,
            position: 76,
            pieces: vec![],
        })
        .encode(),
        Response::News(News::Pieces {
            tag,
            position: 78,
            pieces: vec![
                NewsPiece {
                    stream: s1,
                    number: 77,
                    size: 4,
                    bytes: Some(vec![1, 2, 3, 4]),
                },
                NewsPiece {
                    stream: s1,
                    number: 78,
                    size: 4_000_000,
                    bytes: None,
                },
            ],
        })
        .encode(),
    ]
}

fn mutate(rng: &mut Rng, base: &[u8], out: &mut Vec<u8>) {
    out.clear();
    out.extend_from_slice(base);
    for _ in 0..=rng.below(3) {
        if out.is_empty() {
            out.push(rng.next() as u8);
            continue;
        }
        let at = rng.below(out.len());
        match rng.below(7) {
            0 => out[at] ^= 1 << rng.below(8),
            1 => out[at] = rng.next() as u8,
            2 => out.truncate(at),
            3 => out.insert(at, [0, 1, 2, 127, 255][rng.below(5)]),
            4 => {
                out.remove(at);
            }
            5 => {
                let end = out.len().min(at + 4);
                let fill = if rng.below(2) == 0 { 0xff } else { 0x7f };
                out[at..end].fill(fill);
            }
            _ => out.push(rng.next() as u8),
        }
    }
}

fn check_request(bytes: &[u8]) {
    let (res, usage) = measure(|| Request::decode(bytes));
    assert!(
        usage.largest <= MAX_WIRE_REQUEST_BYTES && usage.peak <= (6 * bytes.len()) as isize,
        "excessive request decode allocation {usage:?} for {} bytes",
        bytes.len()
    );
    if let Ok(req) = res {
        assert_eq!(req.encode(), bytes, "non-canonical request accepted");
    }
}

fn check_response(bytes: &[u8]) {
    let (res, usage) = measure(|| Response::decode(bytes));
    assert!(
        usage.largest <= MAX_WIRE_RESPONSE_BYTES && usage.peak <= (6 * bytes.len()) as isize,
        "excessive response decode allocation {usage:?} for {} bytes",
        bytes.len()
    );
    if let Ok(resp) = res {
        assert_eq!(resp.encode(), bytes, "non-canonical response accepted");
    }
}

fn run_damaged_messages(total: usize) {
    let reqs = seed_requests();
    let resps = seed_responses();
    for r in &reqs {
        check_request(r);
    }
    for r in &resps {
        check_response(r);
    }

    let mut rng = Rng(0x0123_4567_89ab_cdef);
    let mut buf = Vec::with_capacity(512);
    for i in 0..total {
        match i % 4 {
            0 => {
                let seed = &reqs[rng.below(reqs.len())];
                mutate(&mut rng, seed, &mut buf);
                check_request(&buf);
            }
            1 => {
                let seed = &resps[rng.below(resps.len())];
                mutate(&mut rng, seed, &mut buf);
                check_response(&buf);
            }
            2 => {
                let len = rng.below(256);
                buf.clear();
                for _ in 0..len {
                    buf.push(rng.next() as u8);
                }
                check_request(&buf);
            }
            _ => {
                let len = rng.below(256);
                buf.clear();
                for _ in 0..len {
                    buf.push(rng.next() as u8);
                }
                check_response(&buf);
            }
        }
    }
}

#[test]
fn oversized_messages_reject_before_allocating() {
    let big_req = vec![0u8; MAX_WIRE_REQUEST_BYTES + 1];
    let (res, usage) = measure(|| Request::decode(&big_req));
    assert_eq!(res, Err(Malformed::TooLarge));
    assert_eq!(usage.peak, 0);

    let big_resp = vec![0u8; MAX_WIRE_RESPONSE_BYTES + 1];
    let (res, usage) = measure(|| Response::decode(&big_resp));
    assert_eq!(res, Err(Malformed::TooLarge));
    assert_eq!(usage.peak, 0);
}

#[test]
fn damaged_messages_never_crash_or_overallocate() {
    #[cfg(debug_assertions)]
    let count = 100_000;
    #[cfg(not(debug_assertions))]
    let count = 1_000_000;
    run_damaged_messages(count);
}

#[test]
#[ignore = "slow"]
fn one_million_damaged_messages_always() {
    run_damaged_messages(1_000_000);
}
