//! Random and mutated decoder fuzzing (`--test ipc-decode`) across all generated interfaces.

use std::os::fd::AsFd;
use std::sync::OnceLock;

use frt_ipc::handle::{
    BUFFER_WRITABLE_SEALS, ChannelFd, FileFd, Handle, HandleKind, HandleSet, REGION_REQUIRED_SEALS,
    RegionFd, add_seals, create_memfd,
};
use frt_ipc::{ChannelPair, Encoder, MAX_PAYLOAD_BYTES, decode};

use crate::ipc_fixtures::{
    broker, connector, database, live_group, sample_v1, sample_v2, sample_v3,
};
use crate::memory;
use crate::rng::Rng;

const MEMORY_FACTOR: usize = 6;

#[derive(Debug, Default)]
pub struct DecodeCounts {
    pub inputs: u64,
    pub round_trips: u64,
    pub accepted: u64,
    pub refused: u64,
    pub with_handles: u64,
}

impl DecodeCounts {
    pub fn all(&self) -> Vec<(&'static str, u64)> {
        vec![
            ("round trips", self.round_trips),
            ("mutated/random accepted", self.accepted),
            ("mutated/random refused", self.refused),
            ("inputs with handles", self.with_handles),
        ]
    }

    pub fn too_rare(&self) -> Vec<&'static str> {
        let mut rare = Vec::new();
        if self.round_trips == 0 {
            rare.push("round trips");
        }
        if self.accepted == 0 {
            rare.push("mutated/random accepted");
        }
        if self.refused == 0 {
            rare.push("mutated/random refused");
        }
        if self.with_handles == 0 {
            rare.push("inputs with handles");
        }
        rare
    }
}

/// Reusable template OS handles so fuzzing handle-bearing decoders never leaks or exhausts memfds.
struct TemplateHandles {
    region: RegionFd,
    buffer: frt_ipc::BufferFd,
    channel: ChannelFd,
    _peer_channel: ChannelFd,
    file: FileFd,
}

impl TemplateHandles {
    fn global() -> &'static Self {
        static HANDLES: OnceLock<TemplateHandles> = OnceLock::new();
        HANDLES.get_or_init(|| {
            let rfd = create_memfd(c"fuzz-region", 4096).unwrap();
            add_seals(rfd.as_fd(), REGION_REQUIRED_SEALS).unwrap();
            let region = RegionFd::from_received(rfd).unwrap();

            let bfd = create_memfd(c"fuzz-buf", 4096).unwrap();
            add_seals(bfd.as_fd(), BUFFER_WRITABLE_SEALS).unwrap();
            let buffer = frt_ipc::BufferFd::from_received(bfd).unwrap();

            let (a, b) = ChannelPair::service_to_app().unwrap();
            let channel = ChannelFd::from_received(a.into_owned_fd()).unwrap();
            let peer_channel = ChannelFd::from_received(b.into_owned_fd()).unwrap();

            let ffd = create_memfd(c"fuzz-file", 1024).unwrap();
            let file = FileFd::from_received(ffd).unwrap();

            Self {
                region,
                buffer,
                channel,
                _peer_channel: peer_channel,
                file,
            }
        })
    }

    fn clone_set(&self, kinds: &[HandleKind]) -> HandleSet {
        let mut set = HandleSet::new();
        for &kind in kinds {
            let fd = match kind {
                HandleKind::Region => self.region.try_clone().unwrap().into_owned_fd(),
                HandleKind::Buffer => self.buffer.try_clone().unwrap().into_owned_fd(),
                HandleKind::Channel => self.channel.try_clone().unwrap().into_owned_fd(),
                HandleKind::File => self.file.try_clone().unwrap().into_owned_fd(),
                HandleKind::Staging => self.buffer.try_clone().unwrap().into_owned_fd(),
            };
            set.push(fd).unwrap();
        }
        set
    }
}

fn rand_text(rng: &mut Rng, max_len: usize) -> String {
    let len = rng.below(max_len + 1);
    let alphabet = b"abcXYZ012_- ";
    (0..len)
        .map(|_| alphabet[rng.below(alphabet.len())] as char)
        .collect()
}

fn rand_bytes(rng: &mut Rng, max_len: usize) -> Vec<u8> {
    let len = rng.below(max_len + 1);
    (0..len).map(|_| rng.next() as u8).collect()
}

fn rand_col_desc(rng: &mut Rng, depth: usize) -> database::ColumnDesc {
    let n_bufs = rng.below(3);
    let buffers = (0..n_bufs)
        .map(|_| database::BufferRef {
            region: rng.below(4) as u32,
            offset: (rng.below(16) as u32) * 64,
            length: rng.below(4096) as u32,
        })
        .collect();
    // Leave depth budget for outer wrappers + list + child record.
    let children = if depth > 0 && rng.percent(35) {
        let n = rng.below(2) + 1;
        (0..n).map(|_| rand_col_desc(rng, depth - 1)).collect()
    } else {
        Vec::new()
    };
    database::ColumnDesc {
        kind: rng.below(20) as u16,
        null_count: rng.below(100) as u64,
        buffers,
        children,
    }
}

fn rand_db_value(rng: &mut Rng) -> database::Value {
    match rng.below(7) {
        0 => database::Value::Null,
        1 => database::Value::Bool(rng.percent(50)),
        2 => database::Value::Int64(rng.next() as i64),
        3 => database::Value::UInt64(rng.next()),
        4 => database::Value::Float64(f64::from_bits(rng.next())),
        5 => database::Value::Text(rand_text(rng, 12)),
        _ => database::Value::Bytes(rand_bytes(rng, 12)),
    }
}

fn rand_sample_v3_item(rng: &mut Rng, version: u16) -> sample_v3::SampleItem {
    sample_v3::SampleItem {
        id: rng.next(),
        name: rand_text(rng, 10),
        priority: if version >= 2 {
            rng.below(100) as u32
        } else {
            10
        },
        note: if version >= 2 && rng.percent(50) {
            Some(rand_text(rng, 8))
        } else {
            None
        },
        active: if version >= 3 { rng.percent(50) } else { true },
    }
}

fn rand_sample_v3_choice(rng: &mut Rng, version: u16) -> sample_v3::SampleChoice {
    let max_case = match version {
        1 => 2,
        2 => 3,
        _ => 4,
    };
    match rng.below(max_case) {
        0 => sample_v3::SampleChoice::Empty,
        1 => sample_v3::SampleChoice::Number(rng.next() as i64),
        2 => sample_v3::SampleChoice::Label {
            tag: rand_text(rng, 8),
            weight: if version >= 3 {
                rng.below(50) as u32
            } else {
                1
            },
        },
        _ => {
            let mut h = [0u8; 32];
            for b in &mut h {
                *b = rng.next() as u8;
            }
            sample_v3::SampleChoice::Hash(h)
        }
    }
}

fn alter(rng: &mut Rng, mut bytes: Vec<u8>) -> Vec<u8> {
    for _ in 0..=rng.below(3) {
        let at = rng.below(bytes.len().max(1));
        match rng.below(7) {
            _ if bytes.is_empty() => bytes.push(rng.next() as u8),
            0 => bytes[at] ^= 1 << rng.below(8),
            1 => bytes[at] = rng.next() as u8,
            2 => bytes.truncate(at),
            3 => bytes.insert(at, *rng.pick(&[0, 1, 255])),
            4 => {
                bytes.remove(at);
            }
            5 => bytes.push(0), // trailing byte
            _ => {
                let end = bytes.len().min(at + 4);
                bytes[at..end].fill(*rng.pick(&[127, 255]));
            }
        }
    }
    bytes
}

fn check_pure<T>(
    label: &str,
    bytes: &[u8],
    decode_fn: impl FnOnce(&[u8]) -> Result<T, frt_ipc::Malformed>,
    encode_fn: impl FnOnce(&T) -> Result<Vec<u8>, frt_ipc::EncodeError>,
    counts: &mut DecodeCounts,
) -> Result<bool, String> {
    counts.inputs += 1;
    let (res, usage) = memory::measure(|| decode_fn(bytes));
    if usage.largest > MAX_PAYLOAD_BYTES || usage.peak > (MEMORY_FACTOR * bytes.len()) as isize {
        return Err(format!(
            "{label}: excessive allocation {usage:?} for {} bytes: {bytes:?}",
            bytes.len()
        ));
    }
    match res {
        Err(_) => {
            counts.refused += 1;
            Ok(false)
        }
        Ok(val) => {
            counts.accepted += 1;
            let re = encode_fn(&val)
                .map_err(|e| format!("{label}: re-encode failed after decode: {e}"))?;
            if re != bytes {
                return Err(format!(
                    "{label}: non-canonical decode\n  in:  {bytes:?}\n  out: {re:?}"
                ));
            }
            Ok(true)
        }
    }
}

fn check_with_handles<T>(
    label: &str,
    bytes: &[u8],
    handle_kinds: &[HandleKind],
    decode_fn: impl FnOnce(&[u8], HandleSet) -> Result<T, frt_ipc::Malformed>,
    encode_fn: impl FnOnce(T) -> Result<(Vec<u8>, HandleSet), frt_ipc::EncodeError>,
    counts: &mut DecodeCounts,
) -> Result<bool, String> {
    counts.inputs += 1;
    if !handle_kinds.is_empty() {
        counts.with_handles += 1;
    }
    let handles = TemplateHandles::global().clone_set(handle_kinds);
    let expected_handles = handles.len();
    let (res, usage) = memory::measure(|| decode_fn(bytes, handles));
    if usage.largest > MAX_PAYLOAD_BYTES || usage.peak > (MEMORY_FACTOR * bytes.len()) as isize {
        return Err(format!(
            "{label}: excessive allocation {usage:?} for {} bytes: {bytes:?}",
            bytes.len()
        ));
    }
    match res {
        Err(_) => {
            counts.refused += 1;
            Ok(false)
        }
        Ok(val) => {
            counts.accepted += 1;
            let (re_bytes, re_handles) = encode_fn(val)
                .map_err(|e| format!("{label}: re-encode failed after decode: {e}"))?;
            if re_bytes != bytes || re_handles.len() != expected_handles {
                return Err(format!(
                    "{label}: non-canonical handle decode (handles {} vs {expected_handles})\n  in:  {bytes:?}\n  out: {re_bytes:?}",
                    re_handles.len()
                ));
            }
            Ok(true)
        }
    }
}

/// Execute one seeded decoder fuzzing run across the generated interfaces.
pub fn run_decode(seed: u64, counts: &mut DecodeCounts) -> Result<(), String> {
    let mut rng = Rng::new(seed);
    let rand_payload = |rng: &mut Rng| -> Vec<u8> {
        let len = rng.below(96);
        (0..len).map(|_| rng.next() as u8).collect()
    };

    match rng.below(10) {
        // 0: Database Call (v1 / v2)
        0 => {
            let ver = *rng.pick(&[1u16, 2]);
            let call = match rng.below(if ver >= 2 { 5 } else { 4 }) {
                0 => database::database::Call::Query {
                    query_id: rng.below(100) as u32,
                    params: (0..rng.below(4)).map(|_| rand_db_value(&mut rng)).collect(),
                },
                1 => database::database::Call::Select {
                    sql: rand_text(&mut rng, 20),
                    params: (0..rng.below(3)).map(|_| rand_db_value(&mut rng)).collect(),
                },
                2 => database::database::Call::OpenGroup,
                3 => database::database::Call::Submit {
                    change: database::ChangeBatch {
                        client_seq: rng.next(),
                        steps: vec![database::ChangeStep {
                            table: 1,
                            op: 1,
                            key: vec![rand_db_value(&mut rng)],
                            values: vec![rand_db_value(&mut rng)],
                        }],
                    },
                },
                _ => database::database::Call::PutObject { buffer: rng.next() },
            };
            let (method_id, bytes, _) = call.encode(ver).map_err(|e| format!("{e}"))?;
            let ok = check_pure(
                "database::Call",
                &bytes,
                |b| database::database::Call::decode(ver, method_id, b, HandleSet::new()),
                |v| v.encode(ver).map(|(_, b, _)| b),
                counts,
            )?;
            if !ok {
                return Err("valid database::Call refused".into());
            }
            counts.round_trips += 1;
            for cand in [alter(&mut rng, bytes.clone()), rand_payload(&mut rng)] {
                let mid = if rng.percent(80) {
                    method_id
                } else {
                    rng.below(10) as u16
                };
                check_pure(
                    "database::Call/fuzz",
                    &cand,
                    |b| database::database::Call::decode(ver, mid, b, HandleSet::new()),
                    |v| v.encode(ver).map(|(_, b, _)| b),
                    counts,
                )?;
            }
        }
        // 1: Recursive ColumnDesc & Database StreamItem (BatchDesc)
        1 => {
            let col = rand_col_desc(&mut rng, 2);
            let mut enc = Encoder::new();
            col.encode_for(1, &mut enc).map_err(|e| format!("{e}"))?;
            let bytes = enc.bytes().to_vec();
            let ok = check_pure(
                "ColumnDesc",
                &bytes,
                |b| decode(b, |dec| database::ColumnDesc::decode_for(1, dec)),
                |v| {
                    let mut e = Encoder::new();
                    v.encode_for(1, &mut e)?;
                    Ok(e.into_parts().0)
                },
                counts,
            )?;
            if !ok {
                return Err("valid ColumnDesc refused".into());
            }
            counts.round_trips += 1;
            for cand in [alter(&mut rng, bytes), rand_payload(&mut rng)] {
                check_pure(
                    "ColumnDesc/fuzz",
                    &cand,
                    |b| decode(b, |dec| database::ColumnDesc::decode_for(1, dec)),
                    |v| {
                        let mut e = Encoder::new();
                        v.encode_for(1, &mut e)?;
                        Ok(e.into_parts().0)
                    },
                    counts,
                )?;
            }
        }
        // 2: Database Reply (including handle<channel> on OpenGroup)
        2 => {
            let ver = *rng.pick(&[1u16, 2]);
            let (method_id, bytes, kinds): (u16, Vec<u8>, Vec<HandleKind>) = match rng.below(4) {
                0 => {
                    let ch = TemplateHandles::global().channel.try_clone().unwrap();
                    let (m, b, _) = database::database::Reply::OpenGroup(ch)
                        .encode(ver)
                        .map_err(|e| format!("{e}"))?;
                    (m, b, vec![HandleKind::Channel])
                }
                1 => {
                    let (m, b, _) = database::database::Reply::Submit(
                        database::DatabaseSubmitReply::Committed {
                            version: rng.next(),
                        },
                    )
                    .encode(ver)
                    .map_err(|e| format!("{e}"))?;
                    (m, b, vec![])
                }
                2 => {
                    let (m, b, _) = database::database::Reply::Preview(
                        database::DatabasePreviewReply::Rejected(database::Reason::Invalid(
                            rand_text(&mut rng, 10),
                        )),
                    )
                    .encode(ver)
                    .map_err(|e| format!("{e}"))?;
                    (m, b, vec![])
                }
                _ => {
                    let (m, b, _) = database::database::Reply::PutObject([7u8; 32])
                        .encode(2)
                        .map_err(|e| format!("{e}"))?;
                    (m, b, vec![])
                }
            };
            let check_ver = if method_id == database::database::METHOD_PUT_OBJECT {
                2
            } else {
                ver
            };
            let ok = check_with_handles(
                "database::Reply",
                &bytes,
                &kinds,
                |b, h| database::database::Reply::decode(check_ver, method_id, b, h),
                |v| v.encode(check_ver).map(|(_, b, h)| (b, h)),
                counts,
            )?;
            if !ok {
                return Err("valid database::Reply refused".into());
            }
            counts.round_trips += 1;
            let cand = alter(&mut rng, bytes);
            check_with_handles(
                "database::Reply/fuzz",
                &cand,
                &kinds,
                |b, h| database::database::Reply::decode(check_ver, method_id, b, h),
                |v| v.encode(check_ver).map(|(_, b, h)| (b, h)),
                counts,
            )?;
        }
        // 3: LiveGroup Event (Region with handle<region>, Changed coalesced)
        3 => {
            let (ev_id, bytes, kinds) = if rng.percent(50) {
                let reg = TemplateHandles::global().region.try_clone().unwrap();
                let (id, b, _) = live_group::live_group::Event::Region {
                    id: rng.below(10) as u32,
                    handle: reg,
                    size: 4096,
                }
                .encode(1)
                .map_err(|e| format!("{e}"))?;
                (id, b, vec![HandleKind::Region])
            } else {
                let (id, b, _) = live_group::live_group::Event::Changed
                    .encode(1)
                    .map_err(|e| format!("{e}"))?;
                (id, b, vec![])
            };
            let ok = check_with_handles(
                "live_group::Event",
                &bytes,
                &kinds,
                |b, h| live_group::live_group::Event::decode(1, ev_id, b, h),
                |v| v.encode(1).map(|(_, b, h)| (b, h)),
                counts,
            )?;
            if !ok {
                return Err("valid live_group::Event refused".into());
            }
            counts.round_trips += 1;
            let cand = alter(&mut rng, bytes);
            check_with_handles(
                "live_group::Event/fuzz",
                &cand,
                &kinds,
                |b, h| live_group::live_group::Event::decode(1, ev_id, b, h),
                |v| v.encode(1).map(|(_, b, h)| (b, h)),
                counts,
            )?;
        }
        // 4: Broker Reply (channel, buffer, file handles)
        4 => {
            let ver = *rng.pick(&[1u16, 2]);
            let (method_id, bytes, kinds) = match rng.below(3) {
                0 => {
                    let b = TemplateHandles::global().buffer.try_clone().unwrap();
                    let (m, bytes, _) = broker::broker::Reply::NewBuffer(broker::BufferGrant {
                        id: rng.next(),
                        handle: b,
                        size: 4096,
                    })
                    .encode(ver)
                    .map_err(|e| format!("{e}"))?;
                    (m, bytes, vec![HandleKind::Buffer])
                }
                1 => {
                    let f = TemplateHandles::global().file.try_clone().unwrap();
                    let (m, bytes, _) = broker::broker::Reply::OpenPickedFile(f)
                        .encode(ver)
                        .map_err(|e| format!("{e}"))?;
                    (m, bytes, vec![HandleKind::File])
                }
                _ => {
                    let (m, bytes, _) = broker::broker::Reply::WhoAmI(broker::PeerInfo {
                        app_id: rng.next(),
                        interface_hash: [3u8; 32],
                    })
                    .encode(2)
                    .map_err(|e| format!("{e}"))?;
                    (m, bytes, vec![])
                }
            };
            let cver = if method_id == broker::broker::METHOD_WHO_AM_I {
                2
            } else {
                ver
            };
            let ok = check_with_handles(
                "broker::Reply",
                &bytes,
                &kinds,
                |b, h| broker::broker::Reply::decode(cver, method_id, b, h),
                |v| v.encode(cver).map(|(_, b, h)| (b, h)),
                counts,
            )?;
            if !ok {
                return Err("valid broker::Reply refused".into());
            }
            counts.round_trips += 1;
            let cand = alter(&mut rng, bytes);
            check_with_handles(
                "broker::Reply/fuzz",
                &cand,
                &kinds,
                |b, h| broker::broker::Reply::decode(cver, method_id, b, h),
                |v| v.encode(cver).map(|(_, b, h)| (b, h)),
                counts,
            )?;
        }
        // 5: Connector Call & Reply
        5 => {
            let call = connector::connector::Call::Request {
                req: connector::HttpRequest {
                    method: "GET".into(),
                    path: rand_text(&mut rng, 16),
                    headers: vec![connector::Header {
                        name: "accept".into(),
                        value: rand_text(&mut rng, 10),
                    }],
                    body: rand_bytes(&mut rng, 16),
                },
            };
            let (mid, bytes, _) = call.encode(1).map_err(|e| format!("{e}"))?;
            let ok = check_pure(
                "connector::Call",
                &bytes,
                |b| connector::connector::Call::decode(1, mid, b, HandleSet::new()),
                |v| v.encode(1).map(|(_, b, _)| b),
                counts,
            )?;
            if !ok {
                return Err("valid connector::Call refused".into());
            }
            counts.round_trips += 1;
            for cand in [alter(&mut rng, bytes), rand_payload(&mut rng)] {
                check_pure(
                    "connector::Call/fuzz",
                    &cand,
                    |b| connector::connector::Call::decode(1, mid, b, HandleSet::new()),
                    |v| v.encode(1).map(|(_, b, _)| b),
                    counts,
                )?;
            }
        }
        // 6: SampleV1 Call
        6 => {
            let call = sample_v1::sample::Call::Echo {
                item: sample_v1::SampleItem {
                    id: rng.next(),
                    name: rand_text(&mut rng, 10),
                },
                choice: if rng.percent(50) {
                    sample_v1::SampleChoice::Empty
                } else {
                    sample_v1::SampleChoice::Number(rng.next() as i64)
                },
            };
            let (mid, bytes, _) = call.encode(1).map_err(|e| format!("{e}"))?;
            let ok = check_pure(
                "sample_v1::Call",
                &bytes,
                |b| sample_v1::sample::Call::decode(1, mid, b, HandleSet::new()),
                |v| v.encode(1).map(|(_, b, _)| b),
                counts,
            )?;
            if !ok {
                return Err("valid sample_v1::Call refused".into());
            }
            counts.round_trips += 1;
            for cand in [alter(&mut rng, bytes), rand_payload(&mut rng)] {
                check_pure(
                    "sample_v1::Call/fuzz",
                    &cand,
                    |b| sample_v1::sample::Call::decode(1, mid, b, HandleSet::new()),
                    |v| v.encode(1).map(|(_, b, _)| b),
                    counts,
                )?;
            }
        }
        // 7: SampleV2 Call & Event across versions 1 and 2
        7 => {
            let ver = *rng.pick(&[1u16, 2]);
            let call = sample_v2::sample::Call::Echo {
                item: sample_v2::SampleItem {
                    id: rng.next(),
                    name: rand_text(&mut rng, 10),
                    priority: if ver >= 2 { rng.below(50) as u32 } else { 10 },
                    note: if ver >= 2 && rng.percent(50) {
                        Some(rand_text(&mut rng, 8))
                    } else {
                        None
                    },
                },
                choice: if ver >= 2 && rng.percent(40) {
                    sample_v2::SampleChoice::Label {
                        tag: rand_text(&mut rng, 6),
                    }
                } else {
                    sample_v2::SampleChoice::Number(rng.next() as i64)
                },
            };
            let (mid, bytes, _) = call.encode(ver).map_err(|e| format!("{e}"))?;
            let ok = check_pure(
                "sample_v2::Call",
                &bytes,
                |b| sample_v2::sample::Call::decode(ver, mid, b, HandleSet::new()),
                |v| v.encode(ver).map(|(_, b, _)| b),
                counts,
            )?;
            if !ok {
                return Err("valid sample_v2::Call refused".into());
            }
            counts.round_trips += 1;
            for cand in [alter(&mut rng, bytes), rand_payload(&mut rng)] {
                let dver = *rng.pick(&[1u16, 2]);
                check_pure(
                    "sample_v2::Call/fuzz",
                    &cand,
                    |b| sample_v2::sample::Call::decode(dver, mid, b, HandleSet::new()),
                    |v| v.encode(dver).map(|(_, b, _)| b),
                    counts,
                )?;
            }
        }
        // 8: SampleV3 Call across versions 1, 2, 3 (including handle<region>? in Attach)
        8 => {
            let ver = *rng.pick(&[1u16, 2, 3]);
            let (mid, bytes, kinds) = if ver == 3 && rng.percent(35) {
                let with_reg = rng.percent(60);
                let region =
                    with_reg.then(|| TemplateHandles::global().region.try_clone().unwrap());
                let kinds = if with_reg {
                    vec![HandleKind::Region]
                } else {
                    vec![]
                };
                let (m, b, _) = sample_v3::sample::Call::Attach {
                    id: rng.next(),
                    region,
                }
                .encode(3)
                .map_err(|e| format!("{e}"))?;
                (m, b, kinds)
            } else {
                let (m, b, _) = sample_v3::sample::Call::Echo {
                    item: rand_sample_v3_item(&mut rng, ver),
                    choice: rand_sample_v3_choice(&mut rng, ver),
                }
                .encode(ver)
                .map_err(|e| format!("{e}"))?;
                (m, b, vec![])
            };
            let ok = check_with_handles(
                "sample_v3::Call",
                &bytes,
                &kinds,
                |b, h| sample_v3::sample::Call::decode(ver, mid, b, h),
                |v| v.encode(ver).map(|(_, b, h)| (b, h)),
                counts,
            )?;
            if !ok {
                return Err("valid sample_v3::Call refused".into());
            }
            counts.round_trips += 1;
            for cand in [alter(&mut rng, bytes), rand_payload(&mut rng)] {
                let dver = *rng.pick(&[1u16, 2, 3]);
                check_with_handles(
                    "sample_v3::Call/fuzz",
                    &cand,
                    &kinds,
                    |b, h| sample_v3::sample::Call::decode(dver, mid, b, h),
                    |v| v.encode(dver).map(|(_, b, h)| (b, h)),
                    counts,
                )?;
            }
        }
        // 9: SampleV3 Event across versions 1, 2, 3
        _ => {
            let ver = *rng.pick(&[1u16, 2, 3]);
            let (ev_id, bytes, kinds) = match ver {
                1 => {
                    let (id, b, _) = sample_v3::sample::Event::Updated
                        .encode(1)
                        .map_err(|e| format!("{e}"))?;
                    (id, b, vec![])
                }
                2 => {
                    let (id, b, _) = sample_v3::sample::Event::Notice {
                        code: rng.below(500) as u32,
                        detail: rng.percent(50).then(|| rand_text(&mut rng, 10)),
                    }
                    .encode(2)
                    .map_err(|e| format!("{e}"))?;
                    (id, b, vec![])
                }
                _ => {
                    let reg = TemplateHandles::global().region.try_clone().unwrap();
                    let (id, b, _) = sample_v3::sample::Event::RegionReady {
                        id: rng.below(10) as u32,
                        handle: reg,
                        size: 4096,
                    }
                    .encode(3)
                    .map_err(|e| format!("{e}"))?;
                    (id, b, vec![HandleKind::Region])
                }
            };
            let ok = check_with_handles(
                "sample_v3::Event",
                &bytes,
                &kinds,
                |b, h| sample_v3::sample::Event::decode(ver, ev_id, b, h),
                |v| v.encode(ver).map(|(_, b, h)| (b, h)),
                counts,
            )?;
            if !ok {
                return Err("valid sample_v3::Event refused".into());
            }
            counts.round_trips += 1;
            let cand = alter(&mut rng, bytes);
            let dver = *rng.pick(&[1u16, 2, 3]);
            check_with_handles(
                "sample_v3::Event/fuzz",
                &cand,
                &kinds,
                |b, h| sample_v3::sample::Event::decode(dver, ev_id, b, h),
                |v| v.encode(dver).map(|(_, b, h)| (b, h)),
                counts,
            )?;
        }
    }
    Ok(())
}
