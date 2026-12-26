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
    AppChannel, AppLoop, ChannelFd, ChannelMode, ChannelPair, ChannelState, FileFd, Handle,
    ProtocolEvent, RecvOutcome, Socket,
};
use frt_sandbox::Limits;
use frt_sandbox::listener::SeccompListener;
use frt_sandbox::systemd::StdioMode;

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

type Db = database::Client<AppChannel>;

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
                    let Event::ChannelClosed { number } =
                        Event::decode(1, event_id, &payload, handles).unwrap();
                    self.closed.push(number);
                }
                event => panic!("unexpected event {event:?}"),
            }
        }
        replies
    }

    fn call(&mut self, call: Call) -> Reply {
        self.batch(vec![call]).pop().unwrap()
    }

    fn attach(&mut self, driver: &AppLoop, app: u64, number: u64) -> Db {
        let (call, peer) = add(app, number);
        assert!(matches!(
            self.call(call),
            Reply::AddApp(StoreControlAddAppReply::Ok)
        ));
        let channel = driver.add_channel(peer, 1, ChannelMode::AppToService);
        assert_eq!(channel.wait_handshake(), Ok(1));
        Db::new(channel)
    }
}

fn add(app_id: u64, number: u64) -> (Call, Socket) {
    let (host, peer) = ChannelPair::service_to_app().unwrap();
    (
        Call::AddApp {
            app_id,
            grant_id: app_id + 10,
            number,
            channel: ChannelFd::from_received(host.into_owned_fd()).unwrap(),
        },
        peer,
    )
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

fn rows(app: &Db, query: u32, params: Vec<DbValue>) -> Vec<Vec<DbValue>> {
    match app.query(query, params).unwrap() {
        DatabaseQueryReply::Rows(r) => r.rows.into_iter().map(|r| r.values).collect(),
        other => panic!("query {query}: {other:?}"),
    }
}

#[test]
fn live_versions_revoke_together_and_remove_closes_even_a_batched_channel() {
    use DbValue::{Bool, Text, UInt64 as U};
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
    let open = || Call::Open {
        schema: files.file("schema.sql", SCHEMA),
        device_key: [9; 32],
    };
    let grant = StoreGrant::from(&demo_app_grant());
    let names = || vec!["tasks".into()];
    exercise(spawn(), |ctrl| {
        assert!(matches!(
            ctrl.call(Call::Apps),
            Reply::Apps(StoreControlAppsReply::Refused { .. })
        ));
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
        assert!(matches!(
            ctrl.call(Call::SetRole {
                space: 7,
                role: Some(2)
            }),
            Reply::SetRole(StoreControlSetRoleReply::Ok)
        ));
        for app_id in [1, 2] {
            let reply = ctrl.call(Call::Install {
                app_id,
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
        let old = ctrl.attach(&driver, 1, 10);
        let other = ctrl.attach(&driver, 2, 20);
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
        let field = |name: &str, value| DbField {
            column: name.into(),
            value,
        };
        let archived = DbBatchStep::Row(DbRowStep {
            table: "tasks".into(),
            op: 0,
            key: vec![U(7), U(2)],
            set: vec![
                field("title", Text("Secret".into())),
                field("archived", Bool(true)),
            ],
        });
        let home = DbBatchStep::Row(DbRowStep {
            table: "lists".into(),
            op: 0,
            key: vec![U(7), U(1)],
            set: vec![field("name", Text("Home".into()))],
        });
        assert!(matches!(
            other.submit(1, 1, vec![archived, home]).unwrap(),
            DatabaseSubmitReply::Committed { .. }
        ));
        assert!(matches!(
            ctrl.call(change(grant.clone())),
            Reply::ChangeGrant(StoreControlChangeGrantReply::Ok)
        ));
        let insert = DbBatchStep::Row(DbRowStep {
            table: "tasks".into(),
            op: 0,
            key: vec![U(7), U(1)],
            set: vec![DbField {
                column: "title".into(),
                value: Text("Visible task".into()),
            }],
        });
        assert!(matches!(
            old.submit(1, 1, vec![insert]).unwrap(),
            DatabaseSubmitReply::Committed { .. }
        ));
        let title = Text("Visible task".into());
        assert_eq!(
            rows(&old, 0, vec![U(7)]),
            [vec![U(1), title.clone(), Bool(false)]]
        );
        assert_eq!(
            rows(&old, 1, vec![U(7), Bool(false)]),
            [vec![DbValue::Int64(1)]]
        );
        assert_eq!(
            rows(&old, 2, vec![]),
            [vec![U(7), U(1), Text("Home".into())]]
        );
        assert_eq!(
            rows(&old, 3, vec![]),
            [vec![U(7), U(1), title.clone(), Bool(false)]]
        );
        let update = || DbBatchStep::Sql {
            statement: 0,
            params: vec![Bool(true), U(7), U(1)],
        };
        assert!(matches!(
            old.submit(1, 2, vec![update()]).unwrap(),
            DatabaseSubmitReply::Committed { .. }
        ));
        let v2 = "-- frt queries 1\n-- query 0:\nSELECT title FROM tasks;";
        assert!(matches!(
            ctrl.call(Call::OpenApp {
                app_id: 1,
                queries: Some(files.file("v2.sql", v2)),
                db_name: "tasks".into(),
                db_names: names()
            }),
            Reply::OpenApp(StoreControlOpenAppReply::Ok)
        ));
        let new = ctrl.attach(&driver, 1, 11);
        assert_eq!(rows(&new, 0, vec![]), [vec![title.clone()]]);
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
        assert_eq!(new.query(0, vec![]).unwrap(), DatabaseQueryReply::Revoked);
        assert_eq!(
            old.query(0, vec![U(7)]).unwrap(),
            DatabaseQueryReply::Revoked
        );
        assert_eq!(
            old.submit(1, 3, vec![update()]).unwrap(),
            DatabaseSubmitReply::Revoked
        );
        let (third, peer) = add(1, 12);
        let replies = ctrl.batch(vec![third, Call::Remove { app_id: 1 }]);
        assert!(
            matches!(
                replies.as_slice(),
                [
                    Reply::AddApp(StoreControlAddAppReply::Ok),
                    Reply::Remove(StoreControlRemoveReply::Removed { channels: 3 })
                ]
            ),
            "{replies:?}"
        );
        ctrl.closed.sort_unstable();
        assert_eq!(ctrl.closed, [10, 11, 12]);
        assert!(old.query(0, vec![U(7)]).is_err());
        assert!(new.query(0, vec![]).is_err());
        // Only a Hello may have been queued before the synchronous close.
        assert!(matches!(peer.recv_frame().unwrap(), RecvOutcome::Frame(_)));
        assert!(matches!(peer.recv_frame().unwrap(), RecvOutcome::Closed));
        assert!(matches!(
            ctrl.call(add(1, 13).0),
            Reply::AddApp(StoreControlAddAppReply::Denied)
        ));
        assert_eq!(rows(&other, 0, vec![U(7)]), [vec![U(1), title, Bool(true)]]);
        other.into_inner().close();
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
