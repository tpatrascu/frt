//! Exercise the same transitions with a live client of an independent database.
use super::*;
use frt_sandbox::systemd::list_active_frt_scopes;
use std::os::unix::process::ExitStatusExt;
use std::sync::atomic::{AtomicBool, Ordering};

const LIMIT: Duration = Duration::from_secs(8);

// Both databases have the same schema, but different owners, local names and files.
struct Pair {
    tasks: u64,
    notes: u64,
    viewer: u64,
    db: [u8; 32],
    other: [u8; 32],
    grant: u64,
}

impl Pair {
    fn install(home: &Home) -> Self {
        Self::with_viewer(home, false)
    }

    fn with_viewer(home: &Home, background: bool) -> Self {
        home.with_app();
        let b = home.open();
        let (tasks, db) = writer(home, &b);
        let manifest = writing().replace("database.tasks", "database.notes");
        let notes = install(&b, home.pack("Notes", 1, &manifest, QUERY));
        let other = b
            .state()
            .unwrap()
            .databases
            .into_iter()
            .find(|d| d.id != db)
            .unwrap()
            .id;
        b.create_space_numbered(other, 7).unwrap();
        b.set_role(other, 7, Some(2)).unwrap();
        let mut manifest = uses();
        if background {
            manifest.push_str(BACKGROUND);
        }
        let offer = b.offer(home.pack("Viewer", 1, &manifest, QUERY)).unwrap();
        let viewer = b
            .accept(
                offer,
                Choices {
                    allow_background: background,
                    ..Default::default()
                },
            )
            .unwrap();
        let grant = b
            .state()
            .unwrap()
            .grants
            .into_iter()
            .find(|g| g.holder == viewer)
            .unwrap()
            .id;
        Self {
            tasks,
            notes,
            viewer,
            db,
            other,
            grant,
        }
    }

    fn store(&self, b: &Broker) -> u32 {
        b.store_pid(&format_hex_32(&self.db)).unwrap()
    }

    fn phase(&self, b: &Broker) -> Phase {
        b.store_status(self.db).unwrap().phase
    }

    // Suspend and Resume are a barrier. The app opens its original channel before
    // the fault and uses that very channel to write and read afterwards.
    fn peer(&self, b: &Broker) -> (u64, u32, u32) {
        let run = script(
            b,
            self.notes,
            &[
                "open notes",
                "events 2",
                "insert tasks 7 1 title=Still_here",
                "rows 0 1 7",
            ],
        );
        until(|| b.open_channel_count() == 1);
        (
            run,
            b.app_pid(run).unwrap(),
            b.store_pid(&format_hex_32(&self.other)).unwrap(),
        )
    }

    fn check_peer(&self, b: &Broker, (run, pid, store): (u64, u32, u32)) {
        assert_eq!(b.app_pid(run), Some(pid));
        assert_eq!(b.store_pid(&format_hex_32(&self.other)), Some(store));
        freeze(b, run);
        b.set_visible(run, true).unwrap();
        success(b, run);
        assert_stopped(b, run, ExitReason::Closed);
    }

    fn check_tasks(&self, b: &Broker) {
        let run = script(
            b,
            self.tasks,
            &[
                "open tasks",
                "insert tasks 7 1 title=Recovered",
                "rows 0 1 7",
            ],
        );
        success(b, run);
    }

    fn check_revoked(&self, b: &Broker) {
        assert!(!b.has_active_grant(self.viewer, self.db));
        assert!(!b.state().unwrap().grants.iter().any(|g| g.id == self.grant));
        success(b, script(b, self.viewer, &["denied local"]));
        let apps = b.store_apps(self.db).unwrap();
        assert_eq!(
            apps.iter().map(|a| a.app_id).collect::<Vec<_>>(),
            [self.tasks]
        );
    }
}

/// Hold exactly one step on the thread doing the work. The loop stays free.
struct Pause {
    armed: Arc<AtomicBool>,
    reached: mpsc::Receiver<()>,
    resume: mpsc::Sender<()>,
    // A request for an unknown name after "open" confirms the store handshake.
    opened: mpsc::Receiver<()>,
}

impl Pause {
    fn open(home: &Home, times: Times, step: &'static str) -> (Broker, Self) {
        let (tell, reached) = mpsc::channel();
        let (resume, wait) = mpsc::channel();
        let (notify, opened) = mpsc::channel();
        let wait = Mutex::new(wait);
        let armed = Arc::new(AtomicBool::new(false));
        let pause = Self {
            armed: armed.clone(),
            reached,
            resume,
            opened,
        };
        let hook = move |name| {
            if name == "database denied" {
                let _ = notify.send(());
            }
            if name == step && armed.swap(false, Ordering::SeqCst) {
                tell.send(()).unwrap();
                wait.lock().unwrap().recv_timeout(LIMIT).unwrap();
            }
        };
        let mut paths = Home::paths();
        let host = home.0.join("host");
        std::os::unix::fs::symlink(&paths.store_host_bin, &host).unwrap();
        paths.store_host_bin = host;
        let b = Broker::open_with(&home.0, paths, times, Some(Arc::new(hook))).unwrap();
        (b, pause)
    }
    fn arm(&self) {
        self.armed.store(true, Ordering::SeqCst);
    }
    fn wait(&self) {
        self.reached.recv_timeout(LIMIT).unwrap();
    }
    fn release(&self) {
        self.resume.send(()).unwrap();
    }
}

fn idle_stop(pair: &Pair, b: &Broker) -> Scope {
    b.store_apps(pair.db).unwrap();
    let group = Scope::open(scope(pair.store(b))).unwrap();
    // The control channel closes but the frozen process cannot exit yet.
    group.freeze().unwrap();
    until(|| group.is_frozen().unwrap() == Some(true));
    until(|| pair.phase(b) == Phase::Stopping);
    group
}

const STATES: &[&str] = &[
    "starting-app",
    "running-app",
    "background",
    "suspending",
    "frozen",
    "stopping-app",
    "starting-store",
    "running-store",
    "stopping-store",
    "checker",
];

/// For broker death record every process in every scope, including the sandbox wrappers.
/// The parent checks them before it opens another broker or does any cleanup.
fn kill_at(group: &Scope, broker: bool) {
    if broker {
        let marker = format!("-{}-", std::process::id());
        let slice = group.path().parent().unwrap();
        let mut count = 0;
        for dir in fs::read_dir(slice).unwrap() {
            let dir = dir.unwrap();
            if dir.file_name().to_string_lossy().contains(&marker) {
                let pids = fs::read_to_string(dir.path().join("cgroup.procs")).unwrap();
                assert!(!pids.is_empty());
                for pid in pids.lines() {
                    println!("victim {pid}");
                }
                count += 1;
            }
        }
        assert!(count >= 4, "missing scopes: {count}");
        io::stdout().flush().unwrap();
        unsafe { libc::kill(libc::getpid(), libc::SIGKILL) };
        unreachable!();
    }
    assert!(group.kill().unwrap());
    until(|| !group.path().exists());
}

fn exercise(home: &Home, state: &str, broker: bool) {
    let pair = Pair::install(home);
    let mut times = Times::default();
    if state == "stopping-store" {
        times.stores.idle = Duration::from_millis(350);
    }
    if matches!(state, "suspending" | "stopping-app") {
        times.app_save = Duration::from_secs(2);
    }
    let step = if state == "checker" {
        "checker started"
    } else {
        "store opened"
    };
    let (b, pause) = Pause::open(home, times, step);
    let peer = pair.peer(&b);
    // A second client on the same store must see the first client's write and
    // be able to commit its own, without either client reconnecting.
    let second = script(
        &b,
        pair.notes,
        &[
            "open notes",
            "events 2",
            "rows 0 1 7",
            "insert tasks 7 2 title=Second",
            "rows 0 2 7",
        ],
    );
    let second_pid = b.app_pid(second).unwrap();
    let peers = 2;
    until(|| b.open_channel_count() == peers);
    if matches!(state, "checker" | "starting-store") {
        pause.arm();
    }
    match state {
        "checker" => thread::scope(|s| {
            let package = home.pack("Preview", 1, &uses(), QUERY);
            let (broker_ref, path) = (&b, package.clone());
            let offer = s.spawn(move || broker_ref.offer(path));
            pause.wait();
            let checker = scope_of(&home.0.join("host"), "--check").unwrap();
            kill_at(&checker, broker);
            pause.release();
            assert!(offer.join().unwrap().is_err());
            assert_eq!(staging(home), 0);
            b.offer(&package).unwrap();
        }),
        "starting-store" => {
            let waiting = script(&b, pair.tasks, &["unavailable tasks"]);
            pause.wait();
            assert_eq!(pair.phase(&b), Phase::Starting);
            kill_at(&Scope::open(scope(pair.store(&b))).unwrap(), broker);
            pause.release();
            success(&b, waiting);
            until(|| pair.phase(&b) == Phase::Stopped);
        }
        "running-store" => {
            let run = script(
                &b,
                pair.viewer,
                &[
                    "open local",
                    "denied unknown",
                    "closed",
                    "open local",
                    "rows 0 0 7",
                ],
            );
            pause.opened.recv_timeout(LIMIT).unwrap();
            assert_eq!(b.open_channel_count(), peers + 1);
            let old = pair.store(&b);
            kill_at(&Scope::open(scope(old)).unwrap(), broker);
            success(&b, run);
            assert_ne!(pair.store(&b), old);
        }
        "stopping-store" => {
            let group = idle_stop(&pair, &b);
            kill_at(&group, broker);
            until(|| pair.phase(&b) == Phase::Stopped);
            assert_eq!(b.store_status(pair.db).unwrap().failures, 0);
        }
        _ => {
            let run = match state {
                "starting-app" => run(&b, pair.viewer, &["--spin"]),
                "background" => script(&b, install_background(home, &b, "Player"), &["hold"]),
                _ => script(&b, pair.viewer, &["saving never", "open local", "hold"]),
            };
            let old = b.app_pid(run).unwrap();
            let group = scope_of_app(&b, run);
            if state != "starting-app" {
                until(|| phase(&b, run) == Some(AppPhase::Running));
                if state != "background" {
                    until(|| b.open_channel_count() == peers + 1);
                }
            }
            thread::scope(|s| {
                let expected = match state {
                    "starting-app" => AppPhase::Starting,
                    "running-app" => AppPhase::Running,
                    "background" => {
                        b.set_visible(run, false).unwrap();
                        AppPhase::Background
                    }
                    "suspending" => {
                        b.set_visible(run, false).unwrap();
                        AppPhase::Suspending
                    }
                    "frozen" => {
                        freeze(&b, run);
                        AppPhase::Frozen
                    }
                    "stopping-app" => {
                        s.spawn(|| b.close_app(run).unwrap());
                        AppPhase::Stopping
                    }
                    _ => unreachable!(),
                };
                until(|| phase(&b, run) == Some(expected));
                kill_at(&group, broker);
            });
            match state {
                "stopping-app" => assert_stopped(&b, run, ExitReason::Closed),
                "frozen" | "suspending" => {
                    until(|| b.app_pid(run).is_none());
                    assert_stopped(&b, run, ExitReason::Crashed);
                    b.set_visible(run, true).unwrap();
                }
                _ => {}
            }
            if state != "stopping-app" {
                until(|| b.app_pid(run).is_some_and(|p| p != old));
                b.close_app(run).unwrap();
            }
        }
    }
    pair.check_peer(&b, peer);
    assert_eq!(b.app_pid(second), Some(second_pid));
    freeze(&b, second);
    b.set_visible(second, true).unwrap();
    success(&b, second);
    pair.check_tasks(&b);
}

#[test]
fn surviving_clients_read_and_write_after_each_kill() {
    for state in STATES {
        println!("killing {state}");
        exercise(&Home::new("b3-kill"), state, false);
    }
}

#[test]
#[ignore = "the parent kills this broker"]
fn broker_child() {
    let home = std::mem::ManuallyDrop::new(Home(std::env::var_os("FRT_B3_HOME").unwrap().into()));
    exercise(&home, &std::env::var("FRT_B3_STATE").unwrap(), true);
}

#[test]
fn broker_death_leaves_no_process_or_scope_in_any_state() {
    for state in STATES {
        let home = Home::new("b3-death");
        let child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "scenarios::broker_child",
                "--ignored",
                "--nocapture",
            ])
            .env("FRT_B3_HOME", &home.0)
            .env("FRT_B3_STATE", state)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let marker = format!("-{}-", child.id());
        let result = child.wait_with_output().unwrap();
        let out = String::from_utf8_lossy(&result.stdout);
        assert_eq!(
            result.status.signal(),
            Some(libc::SIGKILL),
            "{state}: {out} {}",
            String::from_utf8_lossy(&result.stderr)
        );
        let victims: Vec<_> = out
            .lines()
            .filter_map(|s| s.strip_prefix("victim "))
            .collect();
        assert!(!victims.is_empty());
        println!("{state}: {victims:?}");
        until(|| {
            victims
                .iter()
                .all(|pid| !Path::new(&format!("/proc/{pid}")).exists())
        });
        until(|| {
            !list_active_frt_scopes()
                .unwrap()
                .iter()
                .any(|s| s.contains(&marker))
        });
    }
}

#[test]
fn channels_wait_for_reconciliation() {
    let home = Home::new("b3-reconcile");
    let pair = Pair::install(&home);
    let (b, pause) = Pause::open(&home, Times::default(), "store opened");
    let peer = pair.peer(&b);
    pause.arm();
    let denied = script(&b, pair.viewer, &["denied local"]);
    pause.wait();
    let run = script(&b, pair.tasks, &["open tasks", "rows 0 0 7"]);
    assert_eq!(
        (pair.phase(&b), b.open_channel_count()),
        (Phase::Starting, 1)
    );
    b.revoke(pair.grant).unwrap();
    success(&b, denied);
    assert_eq!(pair.phase(&b), Phase::Starting);
    pause.release();
    success(&b, run);
    pair.check_revoked(&b);
    pair.check_peer(&b, peer);
}

#[test]
fn revoking_during_an_offer_invalidates_it() {
    let home = Home::new("b3-stale");
    let pair = Pair::install(&home);
    let (b, pause) = Pause::open(&home, Times::default(), "checker started");
    let peer = pair.peer(&b);
    let live = script(
        &b,
        pair.viewer,
        &[
            "open local",
            "denied unknown",
            "event",
            "denied local",
            "closed",
        ],
    );
    pause.opened.recv_timeout(LIMIT).unwrap();
    assert_eq!(b.open_channel_count(), 2);
    let package = home.pack("Viewer", 2, &uses(), QUERY);
    pause.arm();
    let stale = thread::scope(|s| {
        let offer = s.spawn(|| b.offer(package));
        pause.wait();
        b.revoke(pair.grant).unwrap();
        success(&b, live);
        pause.release();
        offer.join().unwrap().unwrap()
    });
    let choices = stale.choices().clone();
    assert_eq!(
        b.accept(stale, choices).unwrap_err().to_string(),
        "stale offer"
    );
    pair.check_revoked(&b);
    pair.check_peer(&b, peer);
}

#[test]
fn foreign_requests_cannot_start_either_store() {
    let home = Home::new("b3-foreign");
    let pair = Pair::install(&home);
    let (b, starts) = observe(&home, Times::default(), "store starting");
    // Two cases: a foreign name, and a declared name with a revoked grant.
    b.revoke(pair.grant).unwrap();
    let a = script(
        &b,
        pair.viewer,
        &["denied tasks", "denied notes", "denied local"],
    );
    let c = script(&b, pair.tasks, &["denied notes"]);
    success(&b, a);
    success(&b, c);
    for id in [pair.db, pair.other] {
        assert_eq!(b.store_status(id).unwrap().phase, Phase::Stopped);
        assert!(b.store_pid(&format_hex_32(&id)).is_none());
    }
    assert_eq!(starts.try_recv(), Err(mpsc::TryRecvError::Empty));
    let peer = pair.peer(&b);
    pair.check_tasks(&b);
    pair.check_peer(&b, peer);
}

// Wait for the loop itself to enqueue work, including when a frozen store cannot read it.
pub(super) fn observe(
    home: &Home,
    times: Times,
    step: &'static str,
) -> (Broker, mpsc::Receiver<()>) {
    let (send, seen) = mpsc::channel();
    let hook = move |name| {
        if name == step {
            let _ = send.send(());
        }
    };
    let b = Broker::open_with(&home.0, Home::paths(), times, Some(Arc::new(hook))).unwrap();
    (b, seen)
}

#[test]
fn a_late_channel_cannot_reinstate_a_revoked_grant() {
    let home = Home::new("b3-late-grant");
    let pair = Pair::install(&home);
    let (b, sent) = observe(&home, Times::default(), "AddApp sent");
    let peer = pair.peer(&b);
    sent.recv_timeout(LIMIT).unwrap();
    b.store_apps(pair.db).unwrap();
    let store = Scope::open(scope(pair.store(&b))).unwrap();
    store.freeze().unwrap();
    until(|| store.is_frozen().unwrap() == Some(true));
    let mut changes = b.events();
    let run = script(&b, pair.viewer, &["denied local"]);
    sent.recv_timeout(LIMIT).unwrap();
    thread::scope(|s| {
        let revoked = s.spawn(|| b.revoke(pair.grant));
        until(|| !b.has_active_grant(pair.viewer, pair.db));
        assert!(!revoked.is_finished());
        store.thaw().unwrap();
        revoked.join().unwrap().unwrap();
    });
    success(&b, run);
    while let Ok(AppEvent::Changed { status, .. }) = changes.try_recv() {
        assert_ne!(status.reason, Some(ExitReason::Crashed));
    }
    pair.check_revoked(&b);
    pair.check_peer(&b, peer);
}

#[test]
fn revoke_while_the_store_is_stopped_stopping_or_in_backoff() {
    for state in ["stopped", "stopping", "backoff"] {
        println!("revoking while {state}");
        let home = Home::new("b3-store-state");
        let pair = Pair::install(&home);
        let mut times = Times::default();
        if state == "stopping" {
            times.stores.idle = Duration::from_millis(400);
        }
        times.stores.pause = Duration::from_secs(2);
        let (b, requests) = observe(&home, times, "database requested");
        let peer = pair.peer(&b);
        requests.recv_timeout(LIMIT).unwrap();
        let mut ending = None;
        match state {
            "stopping" => ending = Some(idle_stop(&pair, &b)),
            "backoff" => {
                for failures in 1..=2 {
                    b.store_apps(pair.db).unwrap();
                    kill_at(&Scope::open(scope(pair.store(&b))).unwrap(), false);
                    until(|| b.store_status(pair.db).unwrap().failures == failures);
                }
            }
            _ => {}
        }
        let waiting = if state == "stopped" {
            None
        } else {
            let run = script(&b, pair.viewer, &["denied local"]);
            requests.recv_timeout(LIMIT).unwrap();
            Some(run)
        };
        let before = pair.phase(&b);
        b.revoke(pair.grant).unwrap();
        if let Some(run) = waiting {
            success(&b, run);
        }
        assert_eq!(pair.phase(&b), before);
        if let Some(group) = ending {
            group.thaw().unwrap();
            until(|| pair.phase(&b) == Phase::Stopped);
        }
        pair.check_revoked(&b);
        pair.check_peer(&b, peer);
    }
}

#[test]
fn revocation_in_every_app_phase() {
    use AppPhase::*;
    for state in [
        Starting, Running, Background, Suspending, Frozen, Stopping, Stopped,
    ] {
        println!("revoking while {state:?}");
        let home = Home::new("b3-revoke-phase");
        let pair = Pair::with_viewer(&home, state == Background);
        let times = Times {
            app_save: Duration::from_secs(2),
            ..Times::default()
        };
        let (b, opened) = observe(&home, times, "database denied");
        let peer = pair.peer(&b);
        let args: &[&str] = match state {
            Starting => &["delay-connect 500", "event", "denied local"],
            Running | Background => &[
                "open local",
                "denied unknown",
                "event",
                "denied local",
                "closed",
            ],
            Suspending | Stopping => &[
                "saving never",
                "open local",
                "denied unknown",
                "events 2",
                "denied local",
                "closed",
            ],
            Frozen => &[
                "open local",
                "denied unknown",
                "events 3",
                "denied local",
                "closed",
            ],
            Stopped => &["open local", "denied unknown", "hold"],
        };
        let run = script(&b, pair.viewer, args);
        if state != Starting {
            opened.recv_timeout(LIMIT).unwrap();
            assert_eq!(b.open_channel_count(), 2);
        }
        thread::scope(|s| {
            match state {
                Background | Suspending | Frozen => b.set_visible(run, false).unwrap(),
                Stopping => {
                    s.spawn(|| b.close_app(run).unwrap());
                }
                Stopped => b.close_app(run).unwrap(),
                _ => {}
            }
            until(|| b.app_status(run).unwrap().unwrap().phase == state);
            b.revoke(pair.grant).unwrap();
            assert_eq!(b.open_channel_count(), 1);
            if state == Frozen {
                let group = scope_of_app(&b, run);
                until(|| group.is_frozen().unwrap() == Some(true));
                b.set_visible(run, true).unwrap();
            }
        });
        if state != Stopped {
            let out = success(&b, run);
            let expected = match state {
                Starting | Running | Background => format!("revoked {}", pair.grant),
                _ => format!("Revoked {{ grant: {} }}", pair.grant),
            };
            assert!(out.lines().any(|line| line == expected), "{state:?}: {out}");
        }
        pair.check_revoked(&b);
        pair.check_peer(&b, peer);
    }
}

#[test]
fn hostile_apps_cannot_keep_running_or_disrupt_other_clients() {
    let home = Home::new("b3-hostile");
    let pair = Pair::install(&home);
    let b = home.open();
    let peer = pair.peer(&b);
    // Zero is never a valid save number, either before or during a Suspend.
    let flood = script(
        &b,
        pair.viewer,
        &[
            "saving never",
            "ready 1",
            "open local",
            "events 1",
            "ready 10000",
            "events 1",
        ],
    );
    until(|| b.open_channel_count() == 2);
    assert!(freeze(&b, flood) >= SAVE);
    b.set_visible(flood, true).unwrap();
    let out = success(&b, flood);
    assert!(
        out.contains("ready 10000") && out.contains("Resume"),
        "{out}"
    );

    let threads = script(&b, pair.viewer, &["saving never", "events 1", "threads"]);
    assert!(freeze(&b, threads) >= SAVE);
    let group = scope_of_app(&b, threads);
    assert!(setting(&b, threads, "pids.current") >= 12);
    let calls = script(&b, pair.viewer, &["saving never", "events 1", "flood"]);
    until(|| phase(&b, calls) == Some(AppPhase::Running));
    b.set_visible(calls, false).unwrap();
    until(|| matches!(phase(&b, calls), None | Some(AppPhase::Frozen)));
    let stats = b.app_stats(calls).unwrap();
    assert!(
        stats.counts.contains_key(&(libc::SYS_socket as u32)),
        "{stats:?}"
    );
    if phase(&b, calls).is_some() {
        b.set_visible(calls, true).unwrap();
    }
    assert_eq!(
        b.wait_exit(calls, LIMIT).unwrap().unwrap().reason,
        ExitReason::Flooded
    );
    assert_stopped(&b, calls, ExitReason::Flooded);
    assert_eq!(group.is_frozen().unwrap(), Some(true));

    let mut changes = b.events();
    let crashing = script(&b, pair.viewer, &["exit 7"]);
    for _ in 0..3 {
        loop {
            let event = changes.recv_timeout(LIMIT).unwrap();
            if let AppEvent::Changed { launch, status } = event
                && launch == crashing
                && status.phase == AppPhase::Stopped
            {
                assert_eq!(status.reason, Some(ExitReason::Crashed));
                break;
            }
        }
    }
    assert_stopped(&b, crashing, ExitReason::Crashed);
    b.set_limits(
        pair.viewer,
        Some(AppLimits {
            memory: 64 << 20,
            threads: 32,
            weight: 10,
            unread_ms: 30_000,
        }),
    )
    .unwrap();
    let hungry = script(&b, pair.viewer, &["eat-memory"]);
    assert_eq!(
        b.wait_exit(hungry, LIMIT).unwrap().unwrap().reason,
        ExitReason::OutOfMemory
    );
    assert_stopped(&b, hungry, ExitReason::OutOfMemory);
    pair.check_tasks(&b);
    pair.check_peer(&b, peer);
    b.close_app(threads).unwrap();
}
