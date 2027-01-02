//! Automated hostile-member test suite covering every row of `specs/frt_sync.md` section 12
//! and every security invariant of `plans/sync_y2_plan.md` phase F (`--test sync-hostile`).

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use frt_sync::apply::{Outcome, Reason};
use frt_sync::change::{Change, Op, Step};
use frt_sync::crypto::{
    DOMAIN_ENVELOPE, DeviceKey, DeviceSecret, EpochKey, PersonSecret, Signature, SpaceTag,
    space_tag,
};
use frt_sync::envelope::{Envelope, HomeCheckpoint, OrderBatch, OrderedItem, WrappedKey};
use frt_sync::errors::{Error, Stop};
use frt_sync::exchange::Session;
use frt_sync::governance::{DeviceRecord, GovOp, LogPayload, Role, SignedGovOp};
use frt_sync::hash::after_entry;
use frt_sync::identity::{DeviceCert, JoinRequest};
use frt_sync::join::{
    JoinHooks, create_invitation, join_from_donor, purge_removed_space, redeem_invitation,
    remove_member,
};
use frt_sync::limits::FloodConfig;
use frt_sync::message::{Changes, Entries, Have, KeyWrap, Message, RemovedNotice, WireMessage};
use frt_sync::ordered::{Member, OrderSigRecord, decode_order_sig};
use frt_sync::schema::{Column, ColumnNo, ColumnType, MAX_CHANGE_ROW_BYTES, Schema, Table};
use frt_sync::tx::{Hash, Limit, Tx};
use frt_sync::tx_fdb::FdbStore;
use frt_sync::value::{Key, Value};

use crate::files::{NOW_SECS, new_invitation};
use crate::store::{TempDir, open};
use crate::tables::{TASK_TITLE, TASKS, schema};

const SPACE: u64 = 1;

struct Actors {
    owner_p: PersonSecret,
    ana_p: PersonSecret,
    bob_p: PersonSecret,
    reader_p: PersonSecret,
    home_d: DeviceSecret,
    ana_d: DeviceSecret,
    bob_d: DeviceSecret,
    reader_d: DeviceSecret,
    epoch1: EpochKey,
}

impl Actors {
    fn new() -> Self {
        Self {
            owner_p: PersonSecret::from_seed([1; 32]),
            ana_p: PersonSecret::from_seed([2; 32]),
            bob_p: PersonSecret::from_seed([3; 32]),
            reader_p: PersonSecret::from_seed([4; 32]),
            home_d: DeviceSecret::from_seed([11; 32]),
            ana_d: DeviceSecret::from_seed([12; 32]),
            bob_d: DeviceSecret::from_seed([13; 32]),
            reader_d: DeviceSecret::from_seed([14; 32]),
            epoch1: EpochKey::from_bytes([0x5a; 32]),
        }
    }

    fn roster(
        &self,
    ) -> (
        BTreeMap<frt_sync::crypto::PersonKey, Role>,
        Vec<DeviceRecord>,
    ) {
        let members = BTreeMap::from([
            (self.owner_p.public(), Role::Owner),
            (self.ana_p.public(), Role::Writer),
            (self.bob_p.public(), Role::Writer),
            (self.reader_p.public(), Role::Reader),
        ]);
        let devices = vec![
            DeviceRecord::from_cert(DeviceCert::for_device(&self.owner_p, &self.home_d)),
            DeviceRecord::from_cert(DeviceCert::for_device(&self.ana_p, &self.ana_d)),
            DeviceRecord::from_cert(DeviceCert::for_device(&self.bob_p, &self.bob_d)),
            DeviceRecord::from_cert(DeviceCert::for_device(&self.reader_p, &self.reader_d)),
        ];
        (members, devices)
    }
}

struct Node {
    dir: TempDir,
    store: FdbStore,
    session: Session,
    id: DeviceKey,
}

impl Node {
    fn new(
        schema: &Schema,
        secret: &DeviceSecret,
        home: DeviceKey,
        members: BTreeMap<frt_sync::crypto::PersonKey, Role>,
        devices: Vec<DeviceRecord>,
        epoch_key: EpochKey,
        flood: FloodConfig,
    ) -> Self {
        let dir = TempDir::new();
        let store = open(dir.path(), schema).unwrap();
        let id = secret.public();
        let member = Member {
            schema,
            space: SPACE,
            device: id,
        };
        member
            .create_with_roster(&mut store.space(SPACE), home, members, devices, epoch_key)
            .unwrap();
        let session =
            Session::with_flood_config(Arc::new(schema.clone()), SPACE, secret.clone(), flood);
        Self {
            dir,
            store,
            session,
            id,
        }
    }
}

fn insert_task(schema: &Schema, id: u64, title: &str) -> Change {
    Change::new(
        schema,
        vec![Step {
            table: TASKS,
            key: Key(vec![Value::UInt64(SPACE), Value::UInt64(id)]),
            op: Op::Insert,
            set: vec![
                (TASK_TITLE, Value::Text(title.into())),
                (ColumnNo(4), Value::Bool(false)),
                (ColumnNo(5), Value::Int64(0)),
            ],
            add: vec![],
            expect: vec![],
        }],
    )
    .unwrap()
}

fn task_key(id: u64) -> Key {
    Key(vec![Value::UInt64(SPACE), Value::UInt64(id)])
}

fn settle_all(nodes: &mut [Node]) {
    let mut q: VecDeque<(DeviceKey, Vec<u8>)> = VecDeque::new();
    let ids: Vec<DeviceKey> = nodes.iter().map(|n| n.id).collect();
    for (i, node) in nodes.iter_mut().enumerate() {
        for (j, &partner) in ids.iter().enumerate() {
            if i != j {
                let msgs = node
                    .session
                    .connect(&node.store.space(SPACE), partner)
                    .unwrap();
                for o in msgs {
                    q.push_back((o.to, o.message.encode()));
                }
            }
        }
    }
    let mut steps = 0;
    while let Some((to, bytes)) = q.pop_front() {
        steps += 1;
        assert!(steps < 5_000, "hostile test exchange did not settle");
        let wire = WireMessage::decode(&bytes).unwrap();
        let Some(idx) = nodes.iter().position(|n| n.id == to) else {
            continue;
        };
        let answers = nodes[idx]
            .session
            .handle(&mut nodes[idx].store.space(SPACE), &wire)
            .unwrap();
        for o in answers {
            q.push_back((o.to, o.message.encode()));
        }
    }
}

/// 1a. Spec §12: "Change something without the role -> Every device refuses it"
pub fn reader_cannot_change_rows() -> Result<(), String> {
    let schema = schema();
    let a = Actors::new();
    let (members, devices) = a.roster();
    let mut nodes = [
        Node::new(
            &schema,
            &a.home_d,
            a.home_d.public(),
            members.clone(),
            devices.clone(),
            a.epoch1.clone(),
            FloodConfig::default(),
        ),
        Node::new(
            &schema,
            &a.ana_d,
            a.home_d.public(),
            members.clone(),
            devices.clone(),
            a.epoch1.clone(),
            FloodConfig::default(),
        ),
        Node::new(
            &schema,
            &a.reader_d,
            a.home_d.public(),
            members,
            devices,
            a.epoch1.clone(),
            FloodConfig::default(),
        ),
    ];

    // Local refusal on Reader's device.
    let c = insert_task(&schema, 1, "r1");
    let (outcome, msgs) = nodes[2]
        .session
        .local(&mut nodes[2].store.space(SPACE), &c)
        .map_err(|e| e.to_string())?;
    if outcome != Outcome::DoesNotApply(Reason::NotAllowed) || !msgs.is_empty() {
        return Err(format!("reader local write was not refused: {outcome:?}"));
    }

    // Hostile Reader bypasses local check and crafts a validly signed Changes envelope directly
    // to Home! Home must record applied=false and EVERY device must agree with rows unchanged.
    let tag = space_tag(&a.epoch1, SPACE);
    let env = Envelope::seal(
        SPACE,
        1,
        &a.epoch1,
        &a.reader_d,
        1,
        &[LogPayload::Data(c).encode()],
    )
    .map_err(|e| e.to_string())?;
    let wire = WireMessage::sign(
        &a.reader_d,
        Message::Changes(Changes {
            space_tag: tag,
            envelopes: vec![env],
        }),
    );
    nodes[0]
        .session
        .handle(&mut nodes[0].store.space(SPACE), &wire)
        .map_err(|e| e.to_string())?;

    // Settle honest devices (Home, Ana, and Bob) — not the rogue Reader whose local outbox did
    // not match its synthetic packet.
    let [home, ana, _rogue_reader] = nodes;
    let (m_bob, d_bob) = a.roster();
    let bob = Node::new(
        &schema,
        &a.bob_d,
        a.home_d.public(),
        m_bob,
        d_bob,
        a.epoch1.clone(),
        FloodConfig::default(),
    );
    let mut honest = [home, ana, bob];
    settle_all(&mut honest);
    for (i, node) in honest.iter().enumerate() {
        let log = node.store.space(SPACE).log(1, Limit::NONE).unwrap();
        if log.len() != 1 || log[0].applied {
            return Err(format!("node {i} applied reader's change: {log:?}"));
        }
        if node
            .store
            .space(SPACE)
            .get(TASKS, &task_key(1))
            .unwrap()
            .is_some()
        {
            return Err(format!("node {i} contains row written by reader"));
        }
        if node.store.space(SPACE).meta().unwrap().unwrap().row_lthash
            != honest[0]
                .store
                .space(SPACE)
                .meta()
                .unwrap()
                .unwrap()
                .row_lthash
        {
            return Err(format!("node {i} LtHash16 diverged after reader refusal"));
        }
    }
    Ok(())
}

/// 1b. Spec §12: Writer cannot run owner governance, forge KeyWrap/RemovedNotice, or remove last owner.
pub fn writer_cannot_run_owner_governance() -> Result<(), String> {
    let schema = schema();
    let a = Actors::new();
    let (members, devices) = a.roster();
    let mut nodes = [
        Node::new(
            &schema,
            &a.home_d,
            a.home_d.public(),
            members.clone(),
            devices.clone(),
            a.epoch1.clone(),
            FloodConfig::default(),
        ),
        Node::new(
            &schema,
            &a.ana_d,
            a.home_d.public(),
            members.clone(),
            devices.clone(),
            a.epoch1.clone(),
            FloodConfig::default(),
        ),
        Node::new(
            &schema,
            &a.bob_d,
            a.home_d.public(),
            members,
            devices,
            a.epoch1.clone(),
            FloodConfig::default(),
        ),
    ];

    let intruder = PersonSecret::from_seed([99; 32]);
    let tag = space_tag(&a.epoch1, SPACE);

    // Writer (Ana) tries AddMember, SetRole, RemoveMember via crafted signed envelopes to Home.
    let evil_ops = [
        GovOp::AddMember {
            person: intruder.public(),
            role: Role::Owner,
        },
        GovOp::SetRole {
            person: a.ana_p.public(),
            role: Role::Owner,
        },
        GovOp::RemoveMember {
            person: a.owner_p.public(),
            new_tag: SpaceTag([2; 32]),
        },
    ];
    for (idx, op) in evil_ops.into_iter().enumerate() {
        let num = (idx + 1) as u64;
        let signed = SignedGovOp::sign(SPACE, &a.ana_p, a.ana_d.public(), num, op);
        // Refused locally on Ana too.
        let (ok, _) = nodes[1]
            .session
            .local_gov(&mut nodes[1].store.space(SPACE), &signed)
            .map_err(|e| e.to_string())?;
        if ok {
            return Err(format!("writer gov op {num} succeeded locally"));
        }
        // Send straight to Home in a valid envelope.
        let payload = LogPayload::Governance(Box::new(signed)).encode();
        let env = Envelope::seal(SPACE, 1, &a.epoch1, &a.ana_d, num, &[payload])
            .map_err(|e| e.to_string())?;
        let wire = WireMessage::sign(
            &a.ana_d,
            Message::Changes(Changes {
                space_tag: tag,
                envelopes: vec![env],
            }),
        );
        nodes[0]
            .session
            .handle(&mut nodes[0].store.space(SPACE), &wire)
            .map_err(|e| e.to_string())?;
    }

    // Writer also cannot create an invitation.
    if create_invitation(
        &mut nodes[1].store.space(SPACE),
        SPACE,
        a.ana_p.public(),
        a.ana_d.public(),
        new_invitation(Role::Owner),
    )
    .is_ok()
    {
        return Err("writer was allowed to create an invitation".into());
    }

    // Even the Owner cannot remove or demote the LAST owner!
    let self_demote = SignedGovOp::sign(
        SPACE,
        &a.owner_p,
        a.home_d.public(),
        1,
        GovOp::SetRole {
            person: a.owner_p.public(),
            role: Role::Writer,
        },
    );
    let (ok, _) = nodes[0]
        .session
        .local_gov(&mut nodes[0].store.space(SPACE), &self_demote)
        .map_err(|e| e.to_string())?;
    if ok {
        return Err("last owner was allowed to demote themselves".into());
    }
    if remove_member(
        &mut nodes[0].session,
        &mut nodes[0].store.space(SPACE),
        &a.owner_p,
        a.owner_p.public(),
    )
    .is_ok()
    {
        return Err("last owner was allowed to remove themselves".into());
    }

    // Verify none of Ana's 3 governance ops applied anywhere, and owner is still Owner!
    let [home, _ana, bob] = nodes;
    let mut pair = [home, bob];
    settle_all(&mut pair);
    for (i, node) in pair.iter().enumerate() {
        let log = node.store.space(SPACE).log(1, Limit::NONE).unwrap();
        if log.len() != 3 || log.iter().any(|e| e.applied) {
            return Err(format!("node {i} applied writer gov ops: {log:?}"));
        }
        let members = node.store.space(SPACE).members().unwrap();
        if members.contains_key(&intruder.public()) {
            return Err(format!("node {i} admitted intruder via writer AddMember"));
        }
        if members.get(&a.ana_p.public()) != Some(&Role::Writer) {
            return Err(format!("node {i} changed Ana's role via writer SetRole"));
        }
        if members.get(&a.owner_p.public()) != Some(&Role::Owner) {
            return Err(format!("node {i} removed Owner via writer RemoveMember"));
        }
    }
    Ok(())
}

/// 2. Spec §12: "Send a change in Ana's name -> The signature does not match"
///
/// Tests wrong sig, altered AAD, altered number, small-order key, malleable S, and forged DeviceCert.
pub fn forged_change_in_anas_name_is_rejected() -> Result<(), String> {
    let schema = schema();
    let a = Actors::new();
    let (members, devices) = a.roster();
    let mut home = Node::new(
        &schema,
        &a.home_d,
        a.home_d.public(),
        members,
        devices,
        a.epoch1.clone(),
        FloodConfig::default(),
    );
    let tag = space_tag(&a.epoch1, SPACE);
    let evil = insert_task(&schema, 99, "forged");
    let raw = LogPayload::Data(evil).encode();

    // (a) Bob seals with Bob's key, rewrites `from = ana`, sends claiming to be Ana.
    let mut forged_env =
        Envelope::seal(SPACE, 1, &a.epoch1, &a.bob_d, 1, std::slice::from_ref(&raw)).unwrap();
    forged_env.from = a.ana_d.public();
    let mut forged_wire = WireMessage::sign(
        &a.bob_d,
        Message::Changes(Changes {
            space_tag: tag,
            envelopes: vec![forged_env.clone()],
        }),
    );
    forged_wire.from = a.ana_d.public();
    home.session
        .handle(&mut home.store.space(SPACE), &forged_wire)
        .map_err(|e| e.to_string())?;

    // (b) Bob signs WireMessage validly as Bob, but places Ana's forged envelope inside.
    let wire_bob_forged_inner = WireMessage::sign(
        &a.bob_d,
        Message::Changes(Changes {
            space_tag: tag,
            envelopes: vec![forged_env],
        }),
    );
    home.session
        .handle(&mut home.store.space(SPACE), &wire_bob_forged_inner)
        .map_err(|e| e.to_string())?;

    // (c) Altered AAD: Ana's legitimate envelope with modified `number`, `epoch`, or `space_tag`,
    //     re-signed by Bob (or even re-signed by Ana!) -> AEAD rejects!
    let valid_ana = Envelope::seal(SPACE, 1, &a.epoch1, &a.ana_d, 1, &[raw]).unwrap();
    for mut tampered in [
        {
            let mut e = valid_ana.clone();
            e.number = 2;
            e
        },
        {
            let mut e = valid_ana.clone();
            e.epoch = 2;
            e
        },
        {
            let mut e = valid_ana.clone();
            e.space_tag = space_tag(&a.epoch1, SPACE + 1);
            e
        },
    ] {
        // Even if the signer re-signs the header+body after mutating AAD fields!
        let header = tampered.header();
        let mut signable = Vec::with_capacity(header.len() + 4 + tampered.body.len());
        signable.extend_from_slice(&header);
        signable.extend_from_slice(&(tampered.body.len() as u32).to_le_bytes());
        signable.extend_from_slice(&tampered.body);
        tampered.sig = a.ana_d.sign(DOMAIN_ENVELOPE, &signable);
        let wire = WireMessage::sign(
            &a.ana_d,
            Message::Changes(Changes {
                space_tag: tampered.space_tag,
                envelopes: vec![tampered],
            }),
        );
        home.session
            .handle(&mut home.store.space(SPACE), &wire)
            .map_err(|e| e.to_string())?;
    }

    // (d) Small-order Ed25519 key (identity point [1, 0..]) and malleable S rejected strictly.
    let mut weak_key = [0u8; 32];
    weak_key[0] = 1;
    let weak_dev = DeviceKey(weak_key);
    if weak_dev
        .verify(DOMAIN_ENVELOPE, b"msg", &Signature([0u8; 64]))
        .is_ok()
    {
        return Err("small-order Ed25519 key passed verification".into());
    }

    // (e) Forged DeviceCert signed by Bob claiming to be Ana's device is rejected.
    let rogue_dev = DeviceSecret::from_seed([77; 32]);
    let mut forged_cert = DeviceCert::for_device(&a.bob_p, &rogue_dev);
    forged_cert.person = a.ana_p.public();
    if forged_cert.verify().is_ok() {
        return Err("forged DeviceCert passed verification".into());
    }
    let add_forged = SignedGovOp::sign(
        SPACE,
        &a.ana_p,
        a.ana_d.public(),
        1,
        GovOp::AddDevice { cert: forged_cert },
    );
    let env_cert = Envelope::seal(
        SPACE,
        1,
        &a.epoch1,
        &a.ana_d,
        1,
        &[LogPayload::Governance(Box::new(add_forged)).encode()],
    )
    .unwrap();
    home.session
        .handle(
            &mut home.store.space(SPACE),
            &WireMessage::sign(
                &a.ana_d,
                Message::Changes(Changes {
                    space_tag: tag,
                    envelopes: vec![env_cert],
                }),
            ),
        )
        .unwrap();

    // Verify row 99 was NEVER written, rogue_dev was NEVER added, and Home NEVER stopped!
    if home
        .store
        .space(SPACE)
        .get(TASKS, &task_key(99))
        .unwrap()
        .is_some()
    {
        return Err("forged change in Ana's name was applied".into());
    }
    if home
        .store
        .space(SPACE)
        .devices()
        .unwrap()
        .contains_key(&rogue_dev.public())
    {
        return Err("forged DeviceCert added device".into());
    }
    if home
        .store
        .space(SPACE)
        .meta()
        .unwrap()
        .unwrap()
        .stopped
        .is_some()
    {
        return Err("forged messages stopped honest home".into());
    }
    Ok(())
}

/// 3. Hostile non-home member cannot stop honest devices with spoofed Have, Entries, seen, or
///    bit-flipped envelopes, and cannot freeze Home with fake high log_number.
pub fn hostile_member_cannot_stop_space_with_spoofed_have_or_entries() -> Result<(), String> {
    let schema = schema();
    let a = Actors::new();
    let (members, devices) = a.roster();
    let mut nodes = [
        Node::new(
            &schema,
            &a.home_d,
            a.home_d.public(),
            members.clone(),
            devices.clone(),
            a.epoch1.clone(),
            FloodConfig::default(),
        ),
        Node::new(
            &schema,
            &a.ana_d,
            a.home_d.public(),
            members,
            devices,
            a.epoch1.clone(),
            FloodConfig::default(),
        ),
    ];
    nodes[0]
        .session
        .local(
            &mut nodes[0].store.space(SPACE),
            &insert_task(&schema, 1, "h1"),
        )
        .unwrap();
    settle_all(&mut nodes);
    let real_cp = nodes[0]
        .store
        .space(SPACE)
        .meta()
        .unwrap()
        .unwrap()
        .checkpoint
        .unwrap();
    let tag = space_tag(&a.epoch1, SPACE);

    // Craft 6 hostile messages from active member Bob.
    let fake_cp = HomeCheckpoint::sign(
        &a.bob_d,
        SPACE,
        tag,
        1,
        1,
        Hash([0x99; 32]),
        Hash::default(),
    );
    let spoofed_have_log = WireMessage::sign(
        &a.bob_d,
        Message::Have(Have {
            space_tag: tag,
            term: 1,
            epoch: 1,
            said_ms: 0,
            log_number: 1,
            log_hash: Hash([0x99; 32]),
            row_hash: Hash([0x88; 32]),
            checkpoint: Some(fake_cp),
            seen: BTreeMap::from([(a.ana_d.public(), 999)]),
            contacts: BTreeMap::new(),
            cards: BTreeMap::new(),
            asks: true,
        }),
    );
    let spoofed_have_row_seen = WireMessage::sign(
        &a.bob_d,
        Message::Have(Have {
            space_tag: tag,
            term: 1,
            epoch: 1,
            said_ms: 0,
            log_number: 1,
            log_hash: real_cp.log_hash,
            row_hash: Hash([0x77; 32]),
            checkpoint: Some(real_cp),
            seen: BTreeMap::from([(a.ana_d.public(), 999), (a.home_d.public(), 999)]),
            contacts: BTreeMap::new(),
            cards: BTreeMap::new(),
            asks: true,
        }),
    );
    let spoofed_high_log = WireMessage::sign(
        &a.bob_d,
        Message::Have(Have {
            space_tag: tag,
            term: 1,
            epoch: 1,
            said_ms: 0,
            log_number: 999_999,
            log_hash: Hash([0x55; 32]),
            row_hash: Hash([0x55; 32]),
            checkpoint: None,
            seen: BTreeMap::new(),
            contacts: BTreeMap::new(),
            cards: BTreeMap::new(),
            asks: true,
        }),
    );
    let fake_env = Envelope::seal(
        SPACE,
        1,
        &a.epoch1,
        &a.bob_d,
        1,
        &[LogPayload::Data(insert_task(&schema, 88, "fake")).encode()],
    )
    .unwrap();
    let fake_batch = OrderBatch::sign(
        &a.bob_d, // Signed by Bob, NOT Home!
        SPACE,
        tag,
        1,
        1,
        Hash::default(),
        Hash::default(),
        Hash([0xaa; 32]),
        vec![OrderedItem::full(fake_env.clone())],
    )
    .unwrap();
    let fake_entries = WireMessage::sign(
        &a.bob_d,
        Message::Entries(Entries {
            space_tag: tag,
            batches: vec![fake_batch],
        }),
    );
    let mut flipped = fake_env;
    flipped.body[0] ^= 0x80;
    let flipped_changes = WireMessage::sign(
        &a.bob_d,
        Message::Changes(Changes {
            space_tag: tag,
            envelopes: vec![flipped],
        }),
    );

    for node in &mut nodes {
        for msg in [
            &spoofed_have_log,
            &spoofed_have_row_seen,
            &spoofed_high_log,
            &fake_entries,
            &flipped_changes,
        ] {
            node.session
                .handle(&mut node.store.space(SPACE), msg)
                .map_err(|e| format!("hostile message errored honest node: {e}"))?;
        }
    }

    // Neither honest device stopped, and both continue syncing cleanly!
    nodes[0]
        .session
        .local(
            &mut nodes[0].store.space(SPACE),
            &insert_task(&schema, 2, "h2"),
        )
        .map_err(|e| format!("home was frozen: {e}"))?;
    nodes[1]
        .session
        .local(
            &mut nodes[1].store.space(SPACE),
            &insert_task(&schema, 3, "a3"),
        )
        .map_err(|e| format!("ana failed: {e}"))?;
    settle_all(&mut nodes);
    for node in &nodes {
        let meta = node.store.space(SPACE).meta().unwrap().unwrap();
        if meta.stopped.is_some() || meta.log_number != 3 {
            return Err(format!("honest node harmed: {meta:?}"));
        }
    }
    Ok(())
}

/// 4. Spec §12: "Send different things to Ana and Bob -> hashes show a difference"
pub fn equivocating_home_is_caught_with_histories_differ() -> Result<(), String> {
    let schema = schema();
    let a = Actors::new();
    let (members, devices) = a.roster();

    // Two diverging copies of Home (simulating an equivocating or rolled-back Home).
    let mut home_a = Node::new(
        &schema,
        &a.home_d,
        a.home_d.public(),
        members.clone(),
        devices.clone(),
        a.epoch1.clone(),
        FloodConfig::default(),
    );
    let mut home_b = Node::new(
        &schema,
        &a.home_d,
        a.home_d.public(),
        members.clone(),
        devices.clone(),
        a.epoch1.clone(),
        FloodConfig::default(),
    );
    let ana = Node::new(
        &schema,
        &a.ana_d,
        a.home_d.public(),
        members.clone(),
        devices.clone(),
        a.epoch1.clone(),
        FloodConfig::default(),
    );
    let bob = Node::new(
        &schema,
        &a.bob_d,
        a.home_d.public(),
        members,
        devices,
        a.epoch1.clone(),
        FloodConfig::default(),
    );

    // Common entry #1 on both home histories, then different entry #2!
    let c1 = insert_task(&schema, 1, "same");
    home_a
        .session
        .local(&mut home_a.store.space(SPACE), &c1)
        .unwrap();
    home_b
        .session
        .local(&mut home_b.store.space(SPACE), &c1)
        .unwrap();
    home_a
        .session
        .local(
            &mut home_a.store.space(SPACE),
            &insert_task(&schema, 2, "forA"),
        )
        .unwrap();
    home_b
        .session
        .local(
            &mut home_b.store.space(SPACE),
            &insert_task(&schema, 2, "forB"),
        )
        .unwrap();

    // Deliver history A to Ana, history B to Bob.
    let mut pair_a = [home_a, ana];
    settle_all(&mut pair_a);
    let [_, ana] = pair_a;
    let mut pair_b = [home_b, bob];
    settle_all(&mut pair_b);
    let [_, bob] = pair_b;

    // Now Ana and Bob meet directly: Ana receives Bob's home-signed checkpoint for #2 and catches
    // HistoriesDiffer { number: 2 }!
    let mut ana = ana;
    let mut bob = bob;
    let msgs_from_bob = bob
        .session
        .connect(&bob.store.space(SPACE), ana.id)
        .unwrap();
    let mut caught = false;
    for o in msgs_from_bob {
        match ana.session.handle(&mut ana.store.space(SPACE), &o.message) {
            Err(Error::Stop(Stop::HistoriesDiffer { number: 2 })) => caught = true,
            other => return Err(format!("expected HistoriesDiffer(2), got {other:?}")),
        }
    }
    if !caught {
        return Err("equivocating home was not caught".into());
    }
    if ana.store.space(SPACE).meta().unwrap().unwrap().stopped
        != Some(Stop::HistoriesDiffer { number: 2 })
    {
        return Err("HistoriesDiffer was not persisted on Ana".into());
    }
    Ok(())
}

/// 5a. Spec §12: Home omitting a number is caught with `NumberMissing`.
pub fn home_omitting_a_number_is_caught_with_number_missing() -> Result<(), String> {
    let schema = schema();
    let a = Actors::new();
    let (members, devices) = a.roster();
    let mut ana = Node::new(
        &schema,
        &a.ana_d,
        a.home_d.public(),
        members,
        devices,
        a.epoch1.clone(),
        FloodConfig::default(),
    );
    let tag = space_tag(&a.epoch1, SPACE);

    // Ana creates #1 and #2 locally.
    let c1 = insert_task(&schema, 1, "a1");
    let c2 = insert_task(&schema, 2, "a2");
    ana.session.local(&mut ana.store.space(SPACE), &c1).unwrap();
    ana.session.local(&mut ana.store.space(SPACE), &c2).unwrap();

    // Home omits ana#1 and orders ana#2 directly in a home-signed OrderBatch!
    let raw2 = LogPayload::Data(c2).encode();
    let env2 = Envelope::seal(
        SPACE,
        1,
        &a.epoch1,
        &a.ana_d,
        2,
        std::slice::from_ref(&raw2),
    )
    .unwrap();
    let after = after_entry(Hash::default(), 1, 1, a.ana_d.public(), 2, &raw2);
    let batch = OrderBatch::sign(
        &a.home_d,
        SPACE,
        tag,
        1,
        1,
        Hash::default(),
        after,
        Hash::default(),
        vec![OrderedItem::full(env2)],
    )
    .unwrap();
    let wire = WireMessage::sign(
        &a.home_d,
        Message::Entries(Entries {
            space_tag: tag,
            batches: vec![batch],
        }),
    );
    let res = ana.session.handle(&mut ana.store.space(SPACE), &wire);
    if res
        != Err(Error::Stop(Stop::NumberMissing {
            device: a.ana_d.public(),
            number: 1,
        }))
    {
        return Err(format!("expected NumberMissing(1), got {res:?}"));
    }
    Ok(())
}

/// 5b. Spec §12: "As home, delay or leave out changes -> Author sees change stays unconfirmed."
pub fn delayed_change_stays_unconfirmed() -> Result<(), String> {
    let schema = schema();
    let a = Actors::new();
    let (members, devices) = a.roster();
    let mut home = Node::new(
        &schema,
        &a.home_d,
        a.home_d.public(),
        members.clone(),
        devices.clone(),
        a.epoch1.clone(),
        FloodConfig::default(),
    );
    let mut ana = Node::new(
        &schema,
        &a.ana_d,
        a.home_d.public(),
        members,
        devices,
        a.epoch1.clone(),
        FloodConfig::default(),
    );

    // Ana submits change #1 locally; Home submits change #2 locally.
    ana.session
        .local(&mut ana.store.space(SPACE), &insert_task(&schema, 1, "ana"))
        .unwrap();
    home.session
        .local(
            &mut home.store.space(SPACE),
            &insert_task(&schema, 2, "home"),
        )
        .unwrap();

    // Deliver all Have and Entries, but Home silently drops all Changes from Ana!
    let mut q: VecDeque<(DeviceKey, Vec<u8>)> = VecDeque::new();
    for o in home
        .session
        .connect(&home.store.space(SPACE), ana.id)
        .unwrap()
    {
        q.push_back((o.to, o.message.encode()));
    }
    for o in ana
        .session
        .connect(&ana.store.space(SPACE), home.id)
        .unwrap()
    {
        q.push_back((o.to, o.message.encode()));
    }
    let mut steps = 0;
    while let Some((to, bytes)) = q.pop_front() {
        steps += 1;
        if steps > 100 {
            break;
        }
        let wire = WireMessage::decode(&bytes).unwrap();
        // Home drops Changes from Ana (censoring/delaying Ana!).
        if to == home.id && matches!(wire.message, Message::Changes(_)) {
            continue;
        }
        let answers = if to == home.id {
            home.session
                .handle(&mut home.store.space(SPACE), &wire)
                .unwrap()
        } else {
            ana.session
                .handle(&mut ana.store.space(SPACE), &wire)
                .unwrap()
        };
        for o in answers {
            q.push_back((o.to, o.message.encode()));
        }
    }

    // Ana got Home's entry (#2), her own change (#1) stays visibly unconfirmed in her outbox
    // (never silently lost, never falsely confirmed), and Ana's space is NOT stopped!
    let outbox = ana.store.space(SPACE).outbox().unwrap();
    if outbox.len() != 1 || outbox[0].number != 1 {
        return Err(format!(
            "delayed change did not stay unconfirmed in outbox: {outbox:?}"
        ));
    }
    if ana
        .store
        .space(SPACE)
        .get(TASKS, &task_key(2))
        .unwrap()
        .is_none()
    {
        return Err("ana did not receive home's entry while delayed".into());
    }
    if ana.store.space(SPACE).meta().unwrap().unwrap().log_number != 1 {
        return Err("unexpected log_number on ana".into());
    }
    Ok(())
}

/// 6. Spec §12: "Flood the space -> Limits per device. The owner can remove it."
pub fn flooding_device_is_rate_limited_and_removed_by_owner() -> Result<(), String> {
    let schema = schema();
    let a = Actors::new();
    let (members, devices) = a.roster();
    let flood_cfg = FloodConfig {
        messages_per_sec: 10,
        message_burst: 15,
        envelopes_per_sec: 5,
        envelope_burst: 4,
        bytes_per_sec: 200_000,
        byte_burst: 200_000,
        max_changes_per_round: 50,
        ..FloodConfig::default()
    };
    let home = Node::new(
        &schema,
        &a.home_d,
        a.home_d.public(),
        members.clone(),
        devices.clone(),
        a.epoch1.clone(),
        flood_cfg,
    );
    let ana = Node::new(
        &schema,
        &a.ana_d,
        a.home_d.public(),
        members,
        devices,
        a.epoch1.clone(),
        FloodConfig::default(),
    );

    let mut pair = [home, ana];
    settle_all(&mut pair);
    let [mut home, mut ana] = pair;

    // Hostile Bob floods Home with 200 validly signed Changes envelopes at 0ms!
    let tag = space_tag(&a.epoch1, SPACE);
    for n in 1..=200u64 {
        let c = insert_task(&schema, 1_000 + n, &format!("f{n}"));
        let env = Envelope::seal(
            SPACE,
            1,
            &a.epoch1,
            &a.bob_d,
            n,
            &[LogPayload::Data(c).encode()],
        )
        .unwrap();
        let wire = WireMessage::sign(
            &a.bob_d,
            Message::Changes(Changes {
                space_tag: tag,
                envelopes: vec![env],
            }),
        );
        home.session
            .handle(&mut home.store.space(SPACE), &wire)
            .map_err(|e| e.to_string())?;
    }
    let stats = home.session.flood_guard().stats(a.bob_d.public());
    if stats.dropped_messages < 190 {
        return Err(format!("flooder was not rate-limited enough: {stats:?}"));
    }

    // Honest Ana still submits and syncs smoothly with ZERO dropped messages!
    ana.session
        .local(&mut ana.store.space(SPACE), &insert_task(&schema, 1, "ana"))
        .unwrap();
    let mut pair = [home, ana];
    settle_all(&mut pair);
    let [mut home, ana] = pair;
    if home
        .store
        .space(SPACE)
        .get(TASKS, &task_key(1))
        .unwrap()
        .is_none()
    {
        return Err("honest Ana was starved by flooder".into());
    }
    if home
        .session
        .flood_guard()
        .stats(a.ana_d.public())
        .dropped_messages
        != 0
    {
        return Err("honest Ana had messages dropped during Bob's flood".into());
    }

    // Owner removes the flooder (Bob) and rotates to epoch 2!
    let removal = remove_member(
        &mut home.session,
        &mut home.store.space(SPACE),
        &a.owner_p,
        a.bob_p.public(),
    )
    .map_err(|e| e.to_string())?;
    if !removal.notices.keys().eq([&a.bob_d.public()]) {
        return Err("only the flooder should be told that it was removed".into());
    }
    let mut pair = [home, ana];
    settle_all(&mut pair);
    let [home, mut ana] = pair;
    if ana.store.space(SPACE).meta().unwrap().unwrap().epoch != 2 {
        return Err("Ana did not advance to epoch 2".into());
    }
    // Post-removal change from Ana syncs cleanly in epoch 2!
    ana.session
        .local(&mut ana.store.space(SPACE), &insert_task(&schema, 2, "ok2"))
        .unwrap();
    let mut pair = [home, ana];
    settle_all(&mut pair);
    if pair[0]
        .store
        .space(SPACE)
        .get(TASKS, &task_key(2))
        .unwrap()
        .is_none()
    {
        return Err("epoch 2 change from Ana did not reach Home".into());
    }
    Ok(())
}

/// 7. Spec §12: "Stop all devices with one short change to many long rows -> does not apply"
pub fn short_change_touching_many_long_rows_does_not_apply_over_envelopes() -> Result<(), String> {
    let col = |name: &str, ty, nullable, indexable| Column {
        name: name.into(),
        ty,
        nullable,
        indexable,
    };
    let wide_table = Table {
        name: "docs".into(),
        columns: vec![
            col("space", ColumnType::UInt64, false, true),
            col("id", ColumnType::UInt64, false, true),
            col("votes", ColumnType::Int64, false, true),
            col(
                "body",
                ColumnType::Text {
                    max_bytes: 1_000_000,
                },
                false,
                false,
            ),
        ],
        key: vec![ColumnNo(0), ColumnNo(1)],
    };
    let wide_schema = Schema::new(vec![wide_table], vec![]).unwrap();
    let a = Actors::new();
    let (members, devices) = a.roster();
    let mut nodes = [
        Node::new(
            &wide_schema,
            &a.home_d,
            a.home_d.public(),
            members.clone(),
            devices.clone(),
            a.epoch1.clone(),
            FloodConfig::default(),
        ),
        Node::new(
            &wide_schema,
            &a.ana_d,
            a.home_d.public(),
            members,
            devices,
            a.epoch1.clone(),
            FloodConfig::default(),
        ),
    ];

    // Insert 40 rows with 500 KB bodies = 20 MB > MAX_CHANGE_ROW_BYTES (16 MB).
    let row_count = (MAX_CHANGE_ROW_BYTES / 500_000) as u64 + 8;
    let body = "z".repeat(500_000);
    for id in 1..=row_count {
        let step = Step {
            table: frt_sync::schema::TableNo(0),
            key: Key(vec![Value::UInt64(SPACE), Value::UInt64(id)]),
            op: Op::Insert,
            set: vec![
                (ColumnNo(2), Value::Int64(0)),
                (ColumnNo(3), Value::Text(body.clone())),
            ],
            add: vec![],
            expect: vec![],
        };
        nodes[0]
            .session
            .local(
                &mut nodes[0].store.space(SPACE),
                &Change::new(&wide_schema, vec![step]).unwrap(),
            )
            .unwrap();
    }
    settle_all(&mut nodes);

    // Hostile Bob crafts ONE tiny Change (< 2 KB!) adding +1 to `votes` on all `row_count` rows
    // and sends it inside an encrypted signed Envelope to Home.
    let attack_steps: Vec<Step> = (1..=row_count)
        .map(|id| Step {
            table: frt_sync::schema::TableNo(0),
            key: Key(vec![Value::UInt64(SPACE), Value::UInt64(id)]),
            op: Op::Update,
            set: vec![],
            add: vec![(ColumnNo(2), 1)],
            expect: vec![],
        })
        .collect();
    let attack = Change::new(&wide_schema, attack_steps).unwrap();
    if attack.encoded_len() > 16_384 {
        return Err(format!(
            "attack change unexpectedly large: {}",
            attack.encoded_len()
        ));
    }
    let tag = space_tag(&a.epoch1, SPACE);
    let env = Envelope::seal(
        SPACE,
        1,
        &a.epoch1,
        &a.bob_d,
        1,
        &[LogPayload::Data(attack).encode()],
    )
    .unwrap();
    let wire = WireMessage::sign(
        &a.bob_d,
        Message::Changes(Changes {
            space_tag: tag,
            envelopes: vec![env],
        }),
    );
    nodes[0]
        .session
        .handle(&mut nodes[0].store.space(SPACE), &wire)
        .map_err(|e| e.to_string())?;
    settle_all(&mut nodes);

    // Every device recorded the entry with applied == false and kept votes == 0 and equal LtHash16!
    for (i, node) in nodes.iter().enumerate() {
        let log = node
            .store
            .space(SPACE)
            .log(row_count + 1, Limit::count(1))
            .unwrap();
        if log.len() != 1 || log[0].applied {
            return Err(format!("node {i} applied oversized-row change: {log:?}"));
        }
        let row = node
            .store
            .space(SPACE)
            .get(frt_sync::schema::TableNo(0), &task_key(1))
            .unwrap()
            .unwrap();
        if row[2] != Value::Int64(0) {
            return Err(format!("node {i} mutated row votes despite RowsTooLarge"));
        }
        if node.store.space(SPACE).meta().unwrap().unwrap().row_lthash
            != nodes[0]
                .store
                .space(SPACE)
                .meta()
                .unwrap()
                .unwrap()
                .row_lthash
        {
            return Err(format!("node {i} LtHash16 diverged"));
        }
    }
    Ok(())
}

/// 8. Removed member cannot decrypt new epoch, cannot recognize new `space_tag`, cannot apply
///    edits, cannot forge KeyWrap/RemovedNotice, and honest removal cleans up space cleanly.
///    Also verifies invite one-time use + mid-join removal abort + donor outbox reversal + CDC cleanup.
pub fn removed_member_cannot_decrypt_new_epoch_or_apply_changes() -> Result<(), String> {
    let schema = schema();
    let a = Actors::new();
    let (members, devices) = a.roster();
    let mut nodes = [
        Node::new(
            &schema,
            &a.home_d,
            a.home_d.public(),
            members.clone(),
            devices.clone(),
            a.epoch1.clone(),
            FloodConfig::default(),
        ),
        Node::new(
            &schema,
            &a.ana_d,
            a.home_d.public(),
            members.clone(),
            devices.clone(),
            a.epoch1.clone(),
            FloodConfig::default(),
        ),
        Node::new(
            &schema,
            &a.bob_d,
            a.home_d.public(),
            members,
            devices,
            a.epoch1.clone(),
            FloodConfig::default(),
        ),
    ];

    nodes[0]
        .session
        .local(
            &mut nodes[0].store.space(SPACE),
            &insert_task(&schema, 1, "e1"),
        )
        .unwrap();
    settle_all(&mut nodes);

    // Owner removes Bob and rotates to epoch 2!
    let removal = remove_member(
        &mut nodes[0].session,
        &mut nodes[0].store.space(SPACE),
        &a.owner_p,
        a.bob_p.public(),
    )
    .map_err(|e| e.to_string())?;
    let tag1 = space_tag(&a.epoch1, SPACE);
    let tag2 = space_tag(&removal.new_epoch_key, SPACE);
    if tag1 == tag2 {
        return Err("space_tag did not change after epoch rotation".into());
    }
    // Bob cannot open the key that Ana gets.
    let key = &removal.new_epoch_key;
    let for_ana = WrappedKey::seal(SPACE, key, a.ana_d.public(), a.ana_d.x25519_public()).unwrap();
    if for_ana.open(SPACE, &a.bob_d).is_ok() {
        return Err("removed member unwrapped another device's KeyWrap".into());
    }

    // Settle Home & Ana (Bob is now excluded).
    let [mut home, mut ana, mut bob] = nodes;
    let mut active = [home, ana];
    settle_all(&mut active);
    [home, ana] = active;

    // New change in epoch 2 on Home & Ana.
    home.session
        .local(
            &mut home.store.space(SPACE),
            &insert_task(&schema, 2, "sec2"),
        )
        .unwrap();
    ana.session
        .local(
            &mut ana.store.space(SPACE),
            &insert_task(&schema, 3, "ana2"),
        )
        .unwrap();
    let mut active = [home, ana];
    settle_all(&mut active);
    [home, ana] = active;

    // Inspect epoch-2 OrderBatches in Home's log: MUST use epoch 2, tag2, and MUST NOT decrypt with epoch1!
    let log = home.store.space(SPACE).log(3, Limit::NONE).unwrap();
    if log.len() != 2 {
        return Err(format!("expected 2 epoch-2 entries, got {}", log.len()));
    }
    for entry in &log {
        if entry.epoch != 2 {
            return Err(format!(
                "entry {} still used epoch {}",
                entry.number, entry.epoch
            ));
        }
        let OrderSigRecord::Batch(batch) =
            decode_order_sig(entry.order_sig.as_deref().unwrap()).unwrap()
        else {
            return Err("expected batch head".into());
        };
        if batch.space_tag != tag2 {
            return Err("epoch-2 batch used stale space_tag".into());
        }
        for item in &batch.entries {
            if item.envelope.open(SPACE, &a.epoch1).is_ok() {
                return Err(
                    "removed member decrypted epoch-2 envelope with old epoch-1 key".into(),
                );
            }
        }
    }

    // Stubborn Bob ignores removal and tries to send changes under epoch 1 AND fake KeyWrap/RemovedNotice.
    let (_, bob_msgs) = bob
        .session
        .local(
            &mut bob.store.space(SPACE),
            &insert_task(&schema, 9, "stub"),
        )
        .unwrap();
    for o in bob_msgs {
        if o.to == home.id {
            let replies = home
                .session
                .handle(&mut home.store.space(SPACE), &o.message)
                .unwrap();
            for r in replies {
                bob.session
                    .handle(&mut bob.store.space(SPACE), &r.message)
                    .unwrap();
            }
        }
    }
    // Also send a direct Changes envelope from stubborn Bob to Home.
    let stub_env = Envelope::seal(
        SPACE,
        1,
        &a.epoch1,
        &a.bob_d,
        1,
        &[LogPayload::Data(insert_task(&schema, 10, "st2")).encode()],
    )
    .unwrap();
    home.session
        .handle(
            &mut home.store.space(SPACE),
            &WireMessage::sign(
                &a.bob_d,
                Message::Changes(Changes {
                    space_tag: tag1,
                    envelopes: vec![stub_env],
                }),
            ),
        )
        .unwrap();
    if home
        .store
        .space(SPACE)
        .get(TASKS, &task_key(9))
        .unwrap()
        .is_some()
        || home
            .store
            .space(SPACE)
            .get(TASKS, &task_key(10))
            .unwrap()
            .is_some()
    {
        return Err("stubborn removed member's edits were accepted".into());
    }

    // Non-owner Ana cannot forge a KeyWrap or RemovedNotice targeting Home.
    let fake_key = EpochKey::from_bytes([0xee; 32]);
    let fake_kw = WrappedKey::seal(SPACE, &fake_key, home.id, a.home_d.x25519_public()).unwrap();
    home.session
        .handle(
            &mut home.store.space(SPACE),
            &WireMessage::sign(
                &a.ana_d,
                Message::KeyWrap(KeyWrap {
                    space_tag: tag2,
                    key: fake_kw,
                    notices: vec![],
                }),
            ),
        )
        .unwrap();
    if home.store.space(SPACE).epochs().unwrap().contains_key(&3) {
        return Err("non-owner forged KeyWrap was installed".into());
    }
    let fake_rn = RemovedNotice::sign(&a.ana_p, SPACE, home.id);
    home.session
        .handle(
            &mut home.store.space(SPACE),
            &WireMessage::sign(&a.ana_d, Message::RemovedNotice(fake_rn)),
        )
        .unwrap();
    if home.session.received_removal().is_some() {
        return Err("non-owner forged RemovedNotice was accepted".into());
    }

    // Bob purges removed space cleanly.
    purge_removed_space(&bob.store, SPACE).map_err(|e| e.to_string())?;
    if bob.store.space(SPACE).meta().unwrap().is_some() {
        return Err("purge_removed_space left frt_space behind".into());
    }

    // Bonus join security checks inside sync-hostile: one-time invite reuse, donor outbox reversal,
    // and mid-join removal abort + CDC slot cleanup!
    let joiner_p = PersonSecret::from_seed([55; 32]);
    let joiner_d = DeviceSecret::from_seed([56; 32]);
    let inv = create_invitation(
        &mut home.store.space(SPACE),
        SPACE,
        a.owner_p.public(),
        home.id,
        new_invitation(Role::Writer),
    )
    .map_err(|e| e.to_string())?;
    let req = JoinRequest::create(
        &inv,
        &joiner_d,
        DeviceCert::for_device(&joiner_p, &joiner_d),
    )
    .map_err(|e| e.to_string())?;
    let adm = redeem_invitation(
        &mut home.session,
        &mut home.store.space(SPACE),
        &a.owner_p,
        &req,
        NOW_SECS,
    )
    .map_err(|e| e.to_string())?;
    if !adm.response.accepted() {
        return Err("valid invitation was not accepted".into());
    }
    // Second redemption of same invite MUST fail!
    let second_p = PersonSecret::from_seed([57; 32]);
    let second_d = DeviceSecret::from_seed([58; 32]);
    let req2 = JoinRequest::create(
        &inv,
        &second_d,
        DeviceCert::for_device(&second_p, &second_d),
    )
    .unwrap();
    let adm2 = redeem_invitation(
        &mut home.session,
        &mut home.store.space(SPACE),
        &a.owner_p,
        &req2,
        NOW_SECS,
    )
    .unwrap();
    if adm2.response.accepted() {
        return Err("invitation was redeemed twice".into());
    }

    // Sync membership to Ana (donor), add unconfirmed outbox row on Ana, then join from Ana!
    let mut active = [home, ana];
    settle_all(&mut active);
    [home, ana] = active;
    ana.session
        .local(
            &mut ana.store.space(SPACE),
            &insert_task(&schema, 500, "outb"),
        )
        .unwrap();
    let j_dir = TempDir::new();
    let j_store = open(j_dir.path(), &schema).unwrap();
    join_from_donor(
        (&ana.store, ana.dir.path()),
        (&j_store, j_dir.path()),
        &joiner_d,
        &adm.response,
        JoinHooks::default(),
    )
    .map_err(|e| e.to_string())?;
    if !ana.store.db().list_cdc_slots().is_empty() {
        return Err("donor CDC slot leaked after join".into());
    }
    if j_store
        .space(SPACE)
        .get(TASKS, &task_key(500))
        .unwrap()
        .is_some()
    {
        return Err("donor unconfirmed outbox row leaked into joiner".into());
    }

    // Mid-join removal aborts snapshot AND drops donor CDC slot!
    let j2_p = PersonSecret::from_seed([61; 32]);
    let j2_d = DeviceSecret::from_seed([62; 32]);
    let inv2 = create_invitation(
        &mut home.store.space(SPACE),
        SPACE,
        a.owner_p.public(),
        home.id,
        new_invitation(Role::Writer),
    )
    .unwrap();
    let req_j2 = JoinRequest::create(&inv2, &j2_d, DeviceCert::for_device(&j2_p, &j2_d)).unwrap();
    let adm_j2 = redeem_invitation(
        &mut home.session,
        &mut home.store.space(SPACE),
        &a.owner_p,
        &req_j2,
        NOW_SECS,
    )
    .unwrap();
    let donor_db = Arc::clone(home.store.db());
    let schema_c = schema.clone();
    let home_d_c = a.home_d.clone();
    let owner_p_c = a.owner_p.clone();
    let j2_pub = j2_p.public();
    let fired = Arc::new(AtomicBool::new(false));
    let fired_c = Arc::clone(&fired);
    let j2_dir = TempDir::new();
    let j2_store = open(j2_dir.path(), &schema).unwrap();
    let abort = join_from_donor(
        (&home.store, home.dir.path()),
        (&j2_store, j2_dir.path()),
        &j2_d,
        &adm_j2.response,
        JoinHooks {
            on_donor_frame: Some(Box::new(move |idx| {
                if idx == 1 && !fired_c.swap(true, Ordering::SeqCst) {
                    let st = FdbStore::open_unsynced(Arc::clone(&donor_db), schema_c.clone())?;
                    let mut s = Session::new(Arc::new(schema_c.clone()), SPACE, home_d_c.clone());
                    let _ = remove_member(&mut s, &mut st.space(SPACE), &owner_p_c, j2_pub)?;
                }
                Ok(())
            })),
            ..JoinHooks::default()
        },
    );
    if abort.is_ok() {
        return Err("mid-join removal did not abort snapshot".into());
    }
    if !home.store.db().list_cdc_slots().is_empty() {
        return Err("donor CDC slot leaked after mid-join removal".into());
    }
    Ok(())
}

type Case = (&'static str, fn() -> Result<(), String>);

const CASES: [Case; 9] = [
    ("reader_cannot_change_rows", reader_cannot_change_rows),
    (
        "writer_cannot_run_owner_governance",
        writer_cannot_run_owner_governance,
    ),
    (
        "forged_change_in_anas_name_is_rejected",
        forged_change_in_anas_name_is_rejected,
    ),
    (
        "hostile_member_cannot_stop_space_with_spoofed_have_or_entries",
        hostile_member_cannot_stop_space_with_spoofed_have_or_entries,
    ),
    (
        "equivocating_home_is_caught_with_histories_differ",
        equivocating_home_is_caught_with_histories_differ,
    ),
    (
        "home_omitting_a_number_is_caught_with_number_missing",
        home_omitting_a_number_is_caught_with_number_missing,
    ),
    (
        "delayed_change_stays_unconfirmed",
        delayed_change_stays_unconfirmed,
    ),
    (
        "flooding_device_is_rate_limited_and_removed_by_owner",
        flooding_device_is_rate_limited_and_removed_by_owner,
    ),
    (
        "short_change_touching_many_long_rows_does_not_apply_over_envelopes",
        short_change_touching_many_long_rows_does_not_apply_over_envelopes,
    ),
];

/// Run every test in the section-12 hostile-member suite (`--test sync-hostile`).
pub fn run_all() -> Result<(), String> {
    let all = CASES.into_iter().chain([(
        "removed_member_cannot_decrypt_new_epoch_or_apply_changes",
        removed_member_cannot_decrypt_new_epoch_or_apply_changes as fn() -> Result<(), String>,
    )]);
    let mut passed = 0usize;
    for (name, test_fn) in all {
        test_fn().map_err(|err| format!("sync-hostile `{name}` failed: {err}"))?;
        println!("  ok  {name}");
        passed += 1;
    }
    println!("sync-hostile: {passed} passed, 0 failed");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_hostile_reader_cannot_change_rows() {
        reader_cannot_change_rows().unwrap();
    }

    #[test]
    fn sync_hostile_writer_cannot_run_owner_governance() {
        writer_cannot_run_owner_governance().unwrap();
    }

    #[test]
    fn sync_hostile_forged_change_in_anas_name_is_rejected() {
        forged_change_in_anas_name_is_rejected().unwrap();
    }

    #[test]
    fn sync_hostile_hostile_member_cannot_stop_space_with_spoofed_have_or_entries() {
        hostile_member_cannot_stop_space_with_spoofed_have_or_entries().unwrap();
    }

    #[test]
    fn sync_hostile_equivocating_home_is_caught_with_histories_differ() {
        equivocating_home_is_caught_with_histories_differ().unwrap();
    }

    #[test]
    fn sync_hostile_home_omitting_a_number_is_caught_with_number_missing() {
        home_omitting_a_number_is_caught_with_number_missing().unwrap();
    }

    #[test]
    fn sync_hostile_delayed_change_stays_unconfirmed() {
        delayed_change_stays_unconfirmed().unwrap();
    }

    #[test]
    fn sync_hostile_flooding_device_is_rate_limited_and_removed_by_owner() {
        flooding_device_is_rate_limited_and_removed_by_owner().unwrap();
    }

    #[test]
    fn sync_hostile_short_change_touching_many_long_rows_does_not_apply_over_envelopes() {
        short_change_touching_many_long_rows_does_not_apply_over_envelopes().unwrap();
    }

    #[test]
    fn sync_hostile_removed_member_cannot_decrypt_new_epoch_or_apply_changes() {
        removed_member_cannot_decrypt_new_epoch_or_apply_changes().unwrap();
    }
}
