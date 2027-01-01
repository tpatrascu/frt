//! B2 Phase E. Exercise the real sandboxed hosts with only FD 3 and read-only SQL files.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use frt_broker::BrokerPaths;
use frt_broker::process::{ManagedProcess, spawn_checker, spawn_package_store};
use frt_broker::proto::store_control::{Call, Event, Reply};
use frt_broker::proto::*;
use frt_broker::store_host::demo_app_grant;
use frt_ipc::{
    AppLoop, ChannelFd, ChannelMode, ChannelPair, ChannelState, FileFd, Handle, ProtocolEvent,
    RecvOutcome, Secret32, Socket,
};
use frt_sandbox::Limits;
use frt_sandbox::listener::SeccompListener;
use frt_sandbox::systemd::StdioMode;
use frt_store::answer::Answer;
use frt_store::batch::{BatchStep, ChangeBatch, RowStep, Submitted};
use frt_store::bundle::Change;
use frt_store::client::{Connection, LiveGroup, connect};
use frt_sync::change::Op;
use frt_sync::crypto::{DeviceSecret, PersonSecret};
use frt_sync::governance::{GovOp, Role, SignedGovOp};
use frt_sync::identity::DeviceCert;
use frt_sync::value::{Row, Value};

const SCHEMA: &str = "
CREATE TABLE tasks (
    space BIGINT UNSIGNED, id BIGINT UNSIGNED, title VARCHAR(200) NOT NULL,
    done BOOLEAN NOT NULL DEFAULT FALSE, archived BOOLEAN NOT NULL DEFAULT FALSE,
    price BIGINT NOT NULL DEFAULT 0, PRIMARY KEY (space, id)
);
CREATE TABLE lists (
    space BIGINT UNSIGNED, id BIGINT UNSIGNED, name VARCHAR(200) NOT NULL,
    secret VARCHAR(200), PRIMARY KEY (space, id)
);";

const SQL: &str = "-- frt queries 1
-- database tasks
-- query 0: uint64
SELECT id, title, done FROM tasks WHERE space = $1 ORDER BY id;
-- query 1: uint64, bool
SELECT count(*) FROM tasks WHERE space = $1 AND done = $2;
-- query 2:
SELECT space, id, name FROM lists ORDER BY space, id;
-- query 3:
SELECT space, id, title, done FROM tasks ORDER BY space, id;
-- live 0: uint64
SELECT id, title FROM tasks WHERE id >= $1;
-- statement 0: bool, uint64, uint64
UPDATE tasks SET done = $1 WHERE space = $2 AND id = $3;
-- index tasks(title)
";

fn paths() -> BrokerPaths {
    let host = Path::new(env!("CARGO_BIN_EXE_frt-store-host"));
    BrokerPaths::with_defaults(
        host.with_file_name("frt-launch"),
        host.with_file_name("frt-escape"),
        host,
        host.with_file_name("frt-net"),
    )
}

struct Temp(PathBuf);

impl Temp {
    fn new(tag: &str) -> Self {
        let path = PathBuf::from(format!(
            "/var/tmp/frt-store-host-{tag}-{}",
            std::process::id()
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn file(&self, name: &str, sql: &str) -> FileFd {
        let path = self.0.join(name);
        fs::write(&path, sql).unwrap();
        let file = File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)
            .unwrap();
        FileFd::from_received(file.into()).unwrap()
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

struct Control {
    socket: Socket,
    state: ChannelState,
    closed: Vec<u64>,
}

impl Control {
    fn receive(&mut self) -> ProtocolEvent {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match self.socket.recv_frame().unwrap() {
                RecvOutcome::Frame(f) => {
                    return self
                        .state
                        .on_frame(f.header, f.payload, f.handles, Instant::now())
                        .unwrap();
                }
                RecvOutcome::Closed => panic!("unexpected control EOF"),
                RecvOutcome::WouldBlock => {
                    assert!(Instant::now() < deadline, "store timed out");
                    thread::sleep(Duration::from_millis(1));
                }
            }
        }
    }

    // Flush all frames before waiting for any reply, including AddApp followed by Remove.
    fn batch(&mut self, calls: Vec<Call>) -> Vec<Reply> {
        let mut pending = Vec::new();
        for call in calls {
            let (method, bytes, handles) = call.encode(1).unwrap();
            let id = self
                .state
                .start_call(method, false, 0, &bytes, handles)
                .unwrap();
            pending.push((id, method));
        }
        self.state.flush_to_socket(&self.socket).unwrap();
        let mut replies = Vec::new();
        while replies.len() < pending.len() {
            match self.receive() {
                ProtocolEvent::ReplyFinal {
                    call_id,
                    payload,
                    handles,
                } => {
                    let (id, method) = pending[replies.len()];
                    assert_eq!(id, call_id);
                    replies.push(Reply::decode(1, method, &payload, handles).unwrap());
                }
                ProtocolEvent::Event {
                    event_id,
                    payload,
                    handles,
                } => {
                    let event = Event::decode(1, event_id, &payload, handles).unwrap();
                    if let Event::ChannelClosed { number } = event {
                        self.closed.push(number);
                    }
                }
                event => panic!("unexpected event {event:?}"),
            }
        }
        replies
    }

    fn call(&mut self, call: Call) -> Reply {
        self.batch(vec![call]).pop().unwrap()
    }

    fn attach(&mut self, driver: &AppLoop, app: u64, number: u64) -> (Connection, LiveGroup) {
        let (call, peer) = add(app, number);
        assert!(matches!(
            self.call(call),
            Reply::AddApp(StoreControlAddAppReply::Ok)
        ));
        connect(driver, peer)
    }
}

fn add(app_id: u64, number: u64) -> (Call, [Socket; 2]) {
    add_version(app_id, number, [1; 32])
}

fn add_version(app_id: u64, number: u64, package: [u8; 32]) -> (Call, [Socket; 2]) {
    let (host, peer) = ChannelPair::service_to_app().unwrap();
    let (live_host, live_peer) = ChannelPair::service_to_app().unwrap();
    let handle = |socket: Socket| ChannelFd::from_received(socket.into_owned_fd()).unwrap();
    let call = Call::AddApp {
        app_id,
        run: 1,
        package,
        grant_id: app_id + 10,
        number,
        channel: handle(host),
        live: handle(live_host),
    };
    (call, [peer, live_peer])
}

fn exercise(
    (mut host, socket, listener): (ManagedProcess, Socket, SeccompListener),
    run: impl FnOnce(&mut Control),
) {
    let monitor = thread::spawn(move || {
        let mut refused = Vec::new();
        loop {
            let mut fd = libc::pollfd {
                fd: listener.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            if unsafe { libc::poll(&mut fd, 1, 15000) } == 0 {
                panic!("host timed out");
            }
            if let Some(notif) = listener.try_recv().unwrap() {
                refused.push(notif.data.nr);
                listener.reply_eperm(notif.id).unwrap();
            } else if fd.revents & libc::POLLHUP != 0 {
                break;
            }
        }
        refused
    });
    let mut ctrl = Control {
        socket,
        state: ChannelState::new(ChannelMode::ServiceToService, 1),
        closed: Vec::new(),
    };
    ctrl.state.flush_to_socket(&ctrl.socket).unwrap();
    assert!(matches!(
        ctrl.receive(),
        ProtocolEvent::HandshakeComplete {
            negotiated_version: 1
        }
    ));
    run(&mut ctrl);
    drop(ctrl);
    let status = host.scoped.wait().unwrap();
    let mut err = String::new();
    host.scoped
        .child_mut()
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut err)
        .unwrap();
    assert!(status.success(), "{status}: {err}");
    assert_eq!(monitor.join().unwrap(), Vec::<i32>::new(), "{err}");
}

#[test]
fn sandboxed_checks_without_a_database() {
    let files = Temp::new("check");
    let check = |schema: &str, sql: &str, grant: StoreGrant, expected| {
        exercise(spawn_checker(&paths(), StdioMode::Piped).unwrap(), |ctrl| {
            let reply = ctrl.call(Call::Check {
                schema: files.file("schema.sql", schema),
                queries: Some(files.file("queries.sql", sql)),
                db_name: "tasks".into(),
                db_names: vec!["tasks".into()],
                grant,
            });
            assert_eq!(
                matches!(reply, Reply::Check(StoreControlCheckReply::Ok)),
                expected,
                "{reply:?}"
            );
        });
    };
    let grant = StoreGrant::from(&demo_app_grant());
    check(SCHEMA, SQL, grant.clone(), true);
    // SQL travels by handle. Both files can exceed the IPC payload limit.
    let padded = format!("-- {}\n{SCHEMA}", "x".repeat((1 << 20) - SCHEMA.len() - 4));
    let mut many = SQL.to_owned();
    for n in 4..10 {
        many += &format!(
            "-- query {n}:\nSELECT id FROM tasks /* {} */;\n",
            "x".repeat(12 << 10)
        );
    }
    check(&padded, &many, grant.clone(), true);
    check(
        SCHEMA,
        &SQL.replace("id, title", "id, price"),
        grant.clone(),
        false,
    );
    let mut read_only = grant.clone();
    read_only.tables[0].update.clear();
    check(SCHEMA, SQL, read_only, false);
    let mut bad = grant.clone();
    bad.tables[0].condition = Some("NOT title".into());
    check(SCHEMA, SQL, bad, false);
    let mut no_indexes = grant.clone();
    no_indexes.indexes = 0;
    check(SCHEMA, SQL, no_indexes, false);
    let large = " ".repeat((1 << 20) + 1);
    check(&large, SQL, grant.clone(), false);
    check(SCHEMA, &large, grant, false);
}

fn rows(app: &Connection, query: usize, params: Vec<Value>) -> Vec<Row> {
    app.all(query, &params).unwrap().1
}

fn step(table: &str, op: Op, id: u64, set: Vec<(&str, Value)>) -> BatchStep {
    BatchStep::Row(RowStep {
        table: table.into(),
        op,
        key: vec![Value::UInt64(7), Value::UInt64(id)],
        set: set
            .into_iter()
            .map(|(name, value)| (name.into(), value))
            .collect(),
        add: vec![],
        expect: vec![],
    })
}

fn committed(app: &Connection, number: u64, steps: Vec<BatchStep>) {
    let answer = app.submit(1, number, ChangeBatch { steps });
    assert!(
        matches!(answer, Ok(Submitted::Committed { .. })),
        "{answer:?}"
    );
}

/// The store never signs, and takes only a signature for what it was asked last.
fn decisions(ctrl: &mut Control, person: &PersonSecret, device: &DeviceSecret) {
    let bea = PersonSecret::from_seed([2; 32]).public();
    let add = |space| Call::Govern {
        space,
        wish: Wish::AddMember {
            person: bea.0.to_vec(),
            role: 1,
        },
    };
    let sign = |by: &PersonSecret, number, role| {
        let op = GovOp::AddMember { person: bea, role };
        let op = SignedGovOp::sign(7, by, device.public(), number, op).encode();
        let notices = Vec::new();
        let ops = vec![op];
        Call::Decide { ops, notices }
    };
    let refused = |reply| {
        matches!(
            reply,
            Reply::Govern(StoreControlGovernReply::Refused { .. })
                | Reply::Decide(StoreControlDecideReply::Refused { .. })
        )
    };
    // Nothing was asked, there is no such space, and no such role.
    assert!(refused(ctrl.call(sign(person, 1, Role::Writer))));
    assert!(refused(ctrl.call(add(8))));
    assert!(refused(ctrl.call(Call::Govern {
        space: 7,
        wish: Wish::SetRole {
            person: person.public().0.to_vec(),
            role: 3,
        },
    })));
    let stranger = PersonSecret::from_seed([3; 32]);
    let wrong = [
        sign(&stranger, 1, Role::Writer),
        sign(person, 1, Role::Owner),
        sign(person, 2, Role::Writer),
        Call::Decide {
            ops: vec![vec![1; 40]],
            notices: Vec::new(),
        },
    ];
    for wrong in wrong {
        let missing = ctrl.call(add(7));
        let Reply::Govern(StoreControlGovernReply::Sign {
            number: 1,
            new_tag: None,
            removed,
        }) = missing
        else {
            panic!("{missing:?}");
        };
        assert!(removed.is_empty());
        assert!(refused(ctrl.call(wrong)));
        // The question is used up.
        assert!(refused(ctrl.call(sign(person, 1, Role::Writer))));
    }
    ctrl.call(add(7));
    let saved = ctrl.call(sign(person, 1, Role::Writer));
    assert!(
        matches!(
            saved,
            Reply::Decide(StoreControlDecideReply::Saved { number: 1 })
        ),
        "{saved:?}"
    );
}

#[test]
fn live_versions_revoke_together_and_remove_closes_even_a_batched_channel() {
    use Value::{Bool, Text, UInt64 as U};
    let files = Temp::new("live");
    let db = files.0.join("db");
    fs::create_dir(&db).unwrap();
    let spawn = || {
        spawn_package_store(
            &paths(),
            "tasks",
            &db,
            Limits::STORE_DEFAULT,
            StdioMode::Piped,
        )
        .unwrap()
    };
    let open_with = |cert| Call::Open {
        schema: files.file("schema.sql", SCHEMA),
        device_seed: Secret32([9; 32]),
        cert,
        card: None,
    };
    let person = PersonSecret::from_seed([1; 32]);
    let cert =
        |seed| DeviceCert::for_device(&person, &DeviceSecret::from_seed([seed; 32])).encode();
    let open = || open_with(cert(9));
    let grant = StoreGrant::from(&demo_app_grant());
    let names = || vec!["tasks".into()];
    exercise(spawn(), |ctrl| {
        assert!(matches!(
            ctrl.call(Call::Apps),
            Reply::Apps(StoreControlAppsReply::Refused { .. })
        ));
        // The certificate of another device, and none at all. Nothing is written.
        for cert in [cert(8), vec![]] {
            assert!(matches!(
                ctrl.call(open_with(cert)),
                Reply::Open(StoreControlOpenReply::Refused { .. })
            ));
        }
        assert_eq!(fs::read_dir(&db).unwrap().count(), 0);
        let reply = ctrl.call(open());
        assert!(
            matches!(reply, Reply::Open(StoreControlOpenReply::Ok)),
            "{reply:?}"
        );
        assert!(matches!(
            ctrl.call(Call::CreateSpace { space: 7 }),
            Reply::CreateSpace(StoreControlCreateSpaceReply::Ok)
        ));
        decisions(ctrl, &person, &DeviceSecret::from_seed([9; 32]));
        for app_id in [1, 2] {
            let reply = ctrl.call(Call::Install {
                app_id,
                package: [1; 32],
                grant: grant.clone(),
                queries: Some(files.file("queries.sql", SQL)),
                db_name: "tasks".into(),
                db_names: names(),
            });
            assert!(
                matches!(reply, Reply::Install(StoreControlInstallReply::Ok)),
                "{reply:?}"
            );
        }
        let driver = AppLoop::spawn(|| {}).unwrap();
        let (old, group) = ctrl.attach(&driver, 1, 10);
        let (other, _) = ctrl.attach(&driver, 2, 20);
        // A second app can populate rows and columns the first one cannot see.
        let mut seed = grant.clone();
        seed.tables[0].condition = None;
        seed.tables[0].read.push("archived".into());
        seed.tables[0].insert.push("archived".into());
        seed.tables[1].insert = seed.tables[1].read.clone();
        let change = |grant| Call::ChangeGrant { app_id: 2, grant };
        assert!(matches!(
            ctrl.call(change(seed)),
            Reply::ChangeGrant(StoreControlChangeGrantReply::Ok)
        ));
        let secret = vec![("title", Text("Secret".into())), ("archived", Bool(true))];
        let archived = step("tasks", Op::Insert, 2, secret);
        let home = vec![("name", Text("Home".into()))];
        let home = step("lists", Op::Insert, 1, home);
        committed(&other, 1, vec![archived, home]);
        assert!(matches!(
            ctrl.call(change(grant.clone())),
            Reply::ChangeGrant(StoreControlChangeGrantReply::Ok)
        ));
        let visible = vec![("title", Text("Visible task".into()))];
        committed(&old, 1, vec![step("tasks", Op::Insert, 1, visible)]);
        let title = Text("Visible task".into());
        assert_eq!(
            rows(&old, 0, vec![U(7)]),
            [vec![U(1), title.clone(), Bool(false)]]
        );
        assert_eq!(
            rows(&old, 1, vec![U(7), Bool(false)]),
            [vec![Value::Int64(1)]]
        );
        assert_eq!(
            rows(&old, 2, vec![]),
            [vec![U(7), U(1), Text("Home".into())]]
        );
        assert_eq!(
            rows(&old, 3, vec![]),
            [vec![U(7), U(1), title.clone(), Bool(false)]]
        );
        // The live query of the package, over shared memory. The archived row stays hidden here too.
        let live = group.add(0, &[U(0)]).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let bundle = loop {
            let bundle = group.take(&[]).unwrap();
            if !bundle.parts.is_empty() {
                break bundle;
            }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        };
        assert_eq!(bundle.parts.len(), 1, "{bundle:?}");
        let Change::Snapshot(first) = &bundle.parts[0].change else {
            panic!("{bundle:?}")
        };
        assert_eq!(bundle.parts[0].live, live);
        let count: usize = first.iter().map(|rows| rows.batch.num_rows()).sum();
        assert_eq!(count, 1);
        let update = || BatchStep::Sql {
            statement: 0,
            params: vec![Bool(true), U(7), U(1)],
        };
        committed(&old, 2, vec![update()]);
        let v2 = "-- frt queries 1\n-- query 0:\nSELECT title FROM tasks;";
        assert!(matches!(
            ctrl.call(Call::OpenApp {
                app_id: 1,
                package: [2; 32],
                old: false,
                queries: Some(files.file("v2.sql", v2)),
                db_name: "tasks".into(),
                db_names: names()
            }),
            Reply::OpenApp(StoreControlOpenAppReply::Ok)
        ));
        let (call, peer) = add_version(1, 11, [2; 32]);
        assert!(matches!(
            ctrl.call(call),
            Reply::AddApp(StoreControlAddAppReply::Ok)
        ));
        let (new, _) = connect(&driver, peer);
        assert_eq!(rows(&new, 0, vec![]), [vec![title.clone()]]);
        // A process of the first version opens the database only now. Its numbers mean what they did.
        let (late, _) = ctrl.attach(&driver, 1, 9);
        assert_eq!(
            rows(&late, 0, vec![U(7)]),
            [vec![U(1), title.clone(), Bool(true)]]
        );
        late.close();
        while !ctrl.closed.contains(&9) {
            ctrl.call(Call::Apps);
        }
        ctrl.closed.clear();
        // Nobody knows what this one means.
        assert!(matches!(
            ctrl.call(add_version(1, 8, [3; 32]).0),
            Reply::AddApp(StoreControlAddAppReply::Denied)
        ));
        assert_eq!(
            rows(&old, 0, vec![U(7)]),
            [vec![U(1), title.clone(), Bool(true)]]
        );
        let mut narrower = grant.clone();
        let t = &mut narrower.tables[0];
        t.read.retain(|c| c != "title");
        t.insert.clear();
        t.update.clear();
        assert!(matches!(
            ctrl.call(Call::ChangeGrant {
                app_id: 1,
                grant: narrower
            }),
            Reply::ChangeGrant(StoreControlChangeGrantReply::Ok)
        ));
        assert_eq!(new.all(0, &[]), Err(Answer::Revoked));
        assert_eq!(old.all(0, &[U(7)]), Err(Answer::Revoked));
        let steps = vec![update()];
        let answer = old.submit(1, 3, ChangeBatch { steps });
        assert_eq!(answer, Err(Answer::Revoked));
        let (third, peers) = add(1, 12);
        // An app can have four, and another one is not affected.
        let (fourth, _fourth) = add(1, 13);
        let (fifth, _fifth) = add(1, 14);
        let remove = Call::Remove { app_id: 1 };
        let replies = ctrl.batch(vec![third, fourth, fifth, remove]);
        assert!(
            matches!(
                replies.as_slice(),
                [
                    Reply::AddApp(StoreControlAddAppReply::Ok),
                    Reply::AddApp(StoreControlAddAppReply::Ok),
                    Reply::AddApp(StoreControlAddAppReply::Denied),
                    Reply::Remove(StoreControlRemoveReply::Removed { channels: 4 })
                ]
            ),
            "{replies:?}"
        );
        ctrl.closed.sort_unstable();
        assert_eq!(ctrl.closed, [10, 11, 12, 13]);
        assert_eq!(old.all(0, &[U(7)]), Err(Answer::Closed));
        assert_eq!(new.all(0, &[]), Err(Answer::Closed));
        assert_eq!(group.add(0, &[U(0)]), Err(Answer::Closed));
        // Only a Hello may have been queued before the synchronous close. The channel for live queries
        // closes too.
        for peer in peers {
            assert!(matches!(peer.recv_frame().unwrap(), RecvOutcome::Frame(_)));
            assert!(matches!(peer.recv_frame().unwrap(), RecvOutcome::Closed));
        }
        assert!(matches!(
            ctrl.call(add(1, 15).0),
            Reply::AddApp(StoreControlAddAppReply::Denied)
        ));
        assert_eq!(rows(&other, 0, vec![U(7)]), [vec![U(1), title, Bool(true)]]);
        other.close();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !ctrl.closed.contains(&20) {
            assert!(Instant::now() < deadline);
            ctrl.call(Call::Apps);
        }
    });
    exercise(spawn(), |ctrl| {
        assert!(matches!(
            ctrl.call(open()),
            Reply::Open(StoreControlOpenReply::Ok)
        ));
        let Reply::Apps(StoreControlAppsReply::Installed { apps }) = ctrl.call(Call::Apps) else {
            panic!("Apps failed")
        };
        assert_eq!(apps, [AppGrant { app_id: 2, grant }]);
    });
}
