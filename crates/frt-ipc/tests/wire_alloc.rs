//! Counting-allocator check for `frt_ipc::wire`: random and mutated wire inputs never panic,
//! never allocate more than 6x the input length, and every accepted input re-encodes identically.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use frt_ipc::{Decoder, EncodeError, Encoder, MAX_PAYLOAD_BYTES, Malformed, decode};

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

#[derive(Debug)]
struct WireSample {
    flag: bool,
    n16: u16,
    n64: u64,
    f: f64,
    hash: [u8; 32],
    text: String,
    raw: Vec<u8>,
    opt: Option<u32>,
    items: Vec<String>,
    choice: SampleChoice,
}

#[derive(Debug)]
enum SampleChoice {
    Unit,
    Num(i64),
    Nested(Vec<u32>),
}

impl WireSample {
    fn encode(&self, enc: &mut Encoder) -> Result<(), EncodeError> {
        enc.write_record(|enc| {
            enc.write_bool(self.flag)?;
            enc.write_u16(self.n16)?;
            enc.write_u64(self.n64)?;
            enc.write_f64(self.f)?;
            enc.write_fixed_bytes(&self.hash)?;
            enc.write_text(&self.text)?;
            enc.write_bytes(&self.raw)?;
            enc.write_option(self.opt, |enc, v| enc.write_u32(v))?;
            enc.write_list(&self.items, |enc, s| enc.write_text(s))?;
            match &self.choice {
                SampleChoice::Unit => enc.write_union(0, |_| Ok(())),
                SampleChoice::Num(v) => enc.write_union(1, |enc| enc.write_i64(*v)),
                SampleChoice::Nested(vs) => {
                    enc.write_union(2, |enc| enc.write_list(vs, |enc, &v| enc.write_u32(v)))
                }
            }
        })
    }

    fn decode(dec: &mut Decoder<'_, '_>) -> Result<Self, Malformed> {
        dec.read_record(|dec| {
            Ok(Self {
                flag: dec.read_bool()?,
                n16: dec.read_u16()?,
                n64: dec.read_u64()?,
                f: dec.read_f64()?,
                hash: dec.read_fixed_bytes()?,
                text: dec.read_text()?,
                raw: dec.read_bytes()?,
                opt: dec.read_option(|dec| dec.read_u32())?,
                items: dec.read_list(4, |dec| dec.read_text())?,
                choice: dec.read_union(|case, dec| match case {
                    0 => Ok(SampleChoice::Unit),
                    1 => Ok(SampleChoice::Num(dec.read_i64()?)),
                    2 => Ok(SampleChoice::Nested(
                        dec.read_list(4, |dec| dec.read_u32())?,
                    )),
                    other => Err(Malformed::UnknownCase(other)),
                })?,
            })
        })
    }
}

fn check_bytes(bytes: &[u8]) {
    let (res, usage) = measure(|| decode(bytes, WireSample::decode));
    assert!(
        usage.largest <= MAX_PAYLOAD_BYTES && usage.peak <= (6 * bytes.len()) as isize,
        "excessive allocation {usage:?} for {} bytes",
        bytes.len()
    );
    if let Ok(val) = res {
        let mut enc = Encoder::new();
        val.encode(&mut enc).unwrap();
        assert_eq!(enc.bytes(), bytes, "non-canonical decode accepted");
    }
}

#[test]
fn random_and_mutated_wire_inputs_respect_memory_and_canonicality() {
    let seed_sample = WireSample {
        flag: true,
        n16: 7,
        n64: 123_456,
        f: 3.5,
        hash: [5; 32],
        text: "hello".into(),
        raw: vec![1, 2, 3],
        opt: Some(42),
        items: vec!["a".into(), "".into(), "bc".into()],
        choice: SampleChoice::Nested(vec![10, 20, 30]),
    };
    let mut enc = Encoder::new();
    seed_sample.encode(&mut enc).unwrap();
    let valid = enc.bytes().to_vec();
    check_bytes(&valid);

    let mut rng = Rng(0x1234_5678_9abc_def0);
    for _ in 0..25_000 {
        let mut mutated = valid.clone();
        for _ in 0..=rng.below(3) {
            let at = rng.below(mutated.len().max(1));
            match rng.below(6) {
                _ if mutated.is_empty() => mutated.push(rng.next() as u8),
                0 => mutated[at] ^= 1 << rng.below(8),
                1 => mutated[at] = rng.next() as u8,
                2 => mutated.truncate(at),
                3 => mutated.insert(at, [0, 1, 255][rng.below(3)]),
                4 => {
                    mutated.remove(at);
                }
                _ => {
                    let end = mutated.len().min(at + 4);
                    mutated[at..end].fill(255);
                }
            }
        }
        check_bytes(&mutated);

        let rlen = rng.below(128);
        let random: Vec<u8> = (0..rlen).map(|_| rng.next() as u8).collect();
        check_bytes(&random);
    }
}
