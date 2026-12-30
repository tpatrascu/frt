//! Phase G release measurements and 60 s idle-wakeup verification (`plans/sandbox_broker_b1_plan.md#11`).
//!
//! Run on an idle computer in release mode:
//! ```sh
//! CARGO_TARGET_DIR=/var/tmp/frt/target cargo build --locked --release -p frt-launch -p frt-escape -p frt-broker
//! CARGO_TARGET_DIR=/var/tmp/frt/target cargo test --locked --release -p frt-broker --test bench_g -- --ignored --nocapture --test-threads=1
//! ```

#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use frt_broker::serve::{BrokerLoop, InitialBrokerState};
use frt_broker::{AppEntry, Broker, BrokerPaths, FixedConfig, StoreEntry};
use frt_ipc::ChannelPair;
use frt_sandbox::bwrap::{BwrapSpec, MountLayout};
use frt_sandbox::checks::{StartupCheckConfig, StartupChecks, spawn_sandboxed};
use frt_sandbox::systemd::{StdioMode, list_active_frt_scopes, scope_cgroup_dir, unique_unit_name};
use frt_sandbox::{Limits, Profile};

const STORE_HOST_BIN: &str = env!("CARGO_BIN_EXE_frt-store-host");
const B1_APP_BIN: &str = env!("CARGO_BIN_EXE_frt-b1-app");

fn sibling_bin(name: &str) -> PathBuf {
    let p = Path::new(STORE_HOST_BIN)
        .parent()
        .expect("bin has parent")
        .join(name);
    assert!(
        p.is_file(),
        "sibling binary `{name}` not found at {}",
        p.display()
    );
    p
}

fn default_paths() -> BrokerPaths {
    BrokerPaths::with_defaults(
        sibling_bin("frt-launch"),
        sibling_bin("frt-escape"),
        STORE_HOST_BIN,
        sibling_bin("frt-net"),
    )
}

fn summarize_ms(label: &str, samples_us: &mut [u64]) -> (f64, f64, f64) {
    samples_us.sort_unstable();
    let n = samples_us.len();
    let min_ms = samples_us[0] as f64 / 1000.0;
    let med_ms = samples_us[n / 2] as f64 / 1000.0;
    let max_ms = samples_us[n - 1] as f64 / 1000.0;
    println!(
        "BENCH [{label}] n={n}: min={min_ms:.2} ms  median={med_ms:.2} ms  max={max_ms:.2} ms"
    );
    (min_ms, med_ms, max_ms)
}

#[derive(Debug, Clone)]
struct ThreadSample {
    pid: u32,
    tid: u32,
    comm: String,
    cpu_ns: u64,
    vol_ctxt: u64,
    nonvol_ctxt: u64,
}

fn read_thread_sample(pid: u32, tid: u32) -> Option<ThreadSample> {
    let comm = fs::read_to_string(format!("/proc/{pid}/task/{tid}/comm"))
        .ok()?
        .trim()
        .to_owned();
    let sched = fs::read_to_string(format!("/proc/{pid}/task/{tid}/schedstat")).ok()?;
    let cpu_ns: u64 = sched.split_whitespace().next()?.parse().ok()?;
    let status = fs::read_to_string(format!("/proc/{pid}/task/{tid}/status")).ok()?;
    let mut vol = 0u64;
    let mut nonvol = 0u64;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("voluntary_ctxt_switches:") {
            vol = rest.trim().parse().unwrap_or(0);
        } else if let Some(rest) = line.strip_prefix("nonvoluntary_ctxt_switches:") {
            nonvol = rest.trim().parse().unwrap_or(0);
        }
    }
    Some(ThreadSample {
        pid,
        tid,
        comm,
        cpu_ns,
        vol_ctxt: vol,
        nonvol_ctxt: nonvol,
    })
}

fn snapshot_cgroup_threads(cg_dir: &Path) -> BTreeMap<(u32, u32), ThreadSample> {
    let mut out = BTreeMap::new();
    let Ok(procs) = fs::read_to_string(cg_dir.join("cgroup.procs")) else {
        return out;
    };
    for line in procs.lines() {
        let Ok(pid) = line.trim().parse::<u32>() else {
            continue;
        };
        let Ok(entries) = fs::read_dir(format!("/proc/{pid}/task")) else {
            continue;
        };
        for entry in entries.flatten() {
            if let Ok(tid) = entry.file_name().to_string_lossy().parse::<u32>()
                && let Some(s) = read_thread_sample(pid, tid)
            {
                out.insert((pid, tid), s);
            }
        }
    }
    out
}

#[test]
#[ignore = "Phase G release benchmark suite (40 runs per metric)"]
fn phase_g_startup_and_overhead_benchmarks() {
    let paths = default_paths();
    let runs = 40usize;

    // 1a. bwrap + frt-launch + small app (NO systemd scope) — 40 runs
    let mut bwrap_only_us = Vec::with_capacity(runs);
    let spec_noscope = BwrapSpec {
        bwrap_path: paths.bwrap_path.clone(),
        launch_bin: paths.launch_bin.clone(),
        profile: Profile::App,
        layout: MountLayout::AppBinary {
            host_binary: PathBuf::from(B1_APP_BIN),
        },
        max_keep_fd: 2,
        boot_fd: None,
        extra_ro_binds: Vec::new(),
        target_args: vec![OsString::from("--bench-noop")],
    };
    let bwrap_args = spec_noscope.build_args().unwrap();
    for _ in 0..runs {
        let t0 = Instant::now();
        let st = Command::new(&paths.bwrap_path)
            .args(&bwrap_args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(st.success());
        bwrap_only_us.push(t0.elapsed().as_micros() as u64);
    }
    summarize_ms("1a bwrap+frt-launch+noop (no scope)", &mut bwrap_only_us);

    // 1b. Full launch with systemd-run --user --scope + bwrap + frt-launch + listener handoff — 40 runs
    let mut full_launch_us = Vec::with_capacity(runs);
    let spec_full = BwrapSpec {
        bwrap_path: paths.bwrap_path.clone(),
        launch_bin: paths.launch_bin.clone(),
        profile: Profile::App,
        layout: MountLayout::AppBinary {
            host_binary: PathBuf::from(B1_APP_BIN),
        },
        max_keep_fd: 2,
        boot_fd: Some(3),
        extra_ro_binds: Vec::new(),
        target_args: vec![OsString::from("--bench-noop")],
    };
    for _ in 0..runs {
        let unit = unique_unit_name("bench-launch");
        let t0 = Instant::now();
        let mut proc = spawn_sandboxed(
            &unit,
            Limits::APP_DEFAULT,
            &spec_full,
            &[],
            StdioMode::Null,
            Duration::from_secs(5),
        )
        .unwrap();
        let st = proc.scoped.wait().unwrap();
        let dt = t0.elapsed().as_micros() as u64;
        assert!(st.success());
        full_launch_us.push(dt);
    }
    let (_, full_med_ms, _) =
        summarize_ms("1b systemd-scope+bwrap+launch+lfd", &mut full_launch_us);
    assert!(
        full_med_ms <= 100.0,
        "full app launch median {full_med_ms:.2} ms exceeded 100 ms gate!"
    );

    // 1c. frt-escape --quick at broker startup — 40 runs
    let mut quick_us = Vec::with_capacity(runs);
    for _ in 0..runs {
        let rep = StartupChecks::run(&StartupCheckConfig {
            bwrap_path: paths.bwrap_path.clone(),
            launch_bin: Some(paths.launch_bin.clone()),
            escape_bin: Some(paths.escape_bin.clone()),
            quick_escape_timeout: Duration::from_secs(5),
        })
        .unwrap();
        quick_us.push(rep.quick_escape_duration.unwrap().as_micros() as u64);
    }
    let (_, quick_med_ms, quick_max_ms) = summarize_ms("1c frt-escape --quick", &mut quick_us);
    assert!(
        quick_med_ms <= 500.0 && quick_max_ms <= 500.0,
        "frt-escape --quick exceeded 500 ms gate!"
    );

    // 1d. Sandboxed frt-store start, open, and first query over direct channel — 40 runs
    // Pre-seed a small database once, then time fresh store sandbox start + app direct first query.
    let db_dir = PathBuf::from(format!("/var/tmp/frt-bench-store-{}", std::process::id()));
    let _ = fs::remove_dir_all(&db_dir);
    fs::create_dir_all(&db_dir).unwrap();
    {
        // Seed DB once with `Broker`.
        let mut init_app = AppEntry::binary(1, B1_APP_BIN);
        init_app.granted_databases = vec!["tasks".into()];
        init_app.args = vec![
            OsString::from("--bench-first-query"),
            OsString::from("tasks"),
        ];
        let b = Broker::start(FixedConfig {
            paths: paths.clone(),
            stores: vec![StoreEntry {
                name: "tasks".into(),
                db_dir: db_dir.clone(),
                limits: Limits::STORE_DEFAULT,
                seed_demo: true,
                stdio: StdioMode::Null,
            }],
            apps: vec![init_app],
            quick_escape_timeout: Duration::from_secs(5),
        })
        .unwrap();
        assert!(
            b.wait_app(1, Duration::from_secs(10))
                .unwrap()
                .unwrap()
                .success()
        );
        b.shutdown();
    }

    let mut store_query_us = Vec::with_capacity(runs);
    for _ in 0..runs {
        // Measure starting the sandboxed store + app, brokering the channel, opening /db, and
        // running the first query (excluding StartupChecks, which is measured separately in 1c).
        let t0 = Instant::now();
        let (store_proc, store_ctrl_sock, store_lfd) = frt_broker::process::spawn_store(
            &paths.bwrap_path,
            &paths.launch_bin,
            &paths.store_host_bin,
            "tasks",
            &db_dir,
            Limits::STORE_DEFAULT,
            false,
            StdioMode::Null,
        )
        .unwrap();
        let (app_proc, app_broker_sock, app_lfd) = frt_broker::process::spawn_app(
            &paths.bwrap_path,
            &paths.launch_bin,
            1,
            MountLayout::AppBinary {
                host_binary: PathBuf::from(B1_APP_BIN),
            },
            false,
            Limits::APP_DEFAULT,
            &[
                OsString::from("--bench-first-query"),
                OsString::from("tasks"),
            ],
            &[],
            StdioMode::Null,
        )
        .unwrap();
        let procs = std::sync::Arc::new(std::sync::Mutex::new(
            frt_broker::process::ProcessTable::default(),
        ));
        procs
            .lock()
            .unwrap()
            .insert_store("tasks".into(), store_proc);
        procs.lock().unwrap().insert_app(1, app_proc);

        let grants = frt_broker::grants::GrantTable::populate_fixed(&[(1, vec!["tasks".into()])]);
        let mut bloop = BrokerLoop::spawn(InitialBrokerState {
            app_channels: vec![(1, app_broker_sock)],
            store_channels: vec![("tasks".into(), store_ctrl_sock)],
            listeners: vec![
                (
                    frt_broker::serve::ListenerOwner::Store("tasks".into()),
                    store_lfd,
                    frt_sandbox::listener::SyscallTracker::new(),
                ),
                (
                    frt_broker::serve::ListenerOwner::App(1),
                    app_lfd,
                    frt_sandbox::listener::SyscallTracker::new(),
                ),
            ],
            processes: std::sync::Arc::clone(&procs),
            grants,
            db_name_map: std::collections::HashMap::new(),
        })
        .unwrap();

        let st = frt_broker::process::wait_app_until(&procs, 1, Duration::from_secs(10))
            .unwrap()
            .unwrap();
        let dt = t0.elapsed().as_micros() as u64;
        assert!(st.status.success());
        bloop.shutdown();
        procs.lock().unwrap().stop_all();
        store_query_us.push(dt);
    }
    summarize_ms(
        "1d sandboxed store+app start + open + first query",
        &mut store_query_us,
    );
    let _ = fs::remove_dir_all(&db_dir);

    // 2a. Syscall overhead: CPU + 5,000 IPC round-trips sandboxed vs unsandboxed (5 runs each)
    let iters = 5_000usize;
    let mut unsandboxed_us = Vec::new();
    for _ in 0..5 {
        let (broker_sock, app_sock) = ChannelPair::service_to_app().unwrap();
        let procs = std::sync::Arc::new(std::sync::Mutex::new(
            frt_broker::process::ProcessTable::default(),
        ));
        let mut bloop = BrokerLoop::spawn(InitialBrokerState {
            app_channels: vec![(1, broker_sock)],
            store_channels: Vec::new(),
            listeners: Vec::new(),
            processes: procs,
            grants: frt_broker::grants::GrantTable::new(),
            db_name_map: std::collections::HashMap::new(),
        })
        .unwrap();
        let app_raw = app_sock.as_raw_fd();
        let mut cmd = Command::new(B1_APP_BIN);
        cmd.args(["--bench-cpu-ipc", &iters.to_string()]);
        unsafe {
            cmd.pre_exec(move || {
                if libc::dup2(app_raw, 3) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let out = cmd.output().unwrap();
        drop(app_sock);
        bloop.shutdown();
        assert!(out.status.success());
        let txt = String::from_utf8_lossy(&out.stdout);
        let us: u64 = txt
            .split_whitespace()
            .find_map(|t| t.strip_prefix("total_us="))
            .unwrap()
            .parse()
            .unwrap();
        unsandboxed_us.push(us);
    }

    let mut sandboxed_us = Vec::new();
    for _ in 0..5 {
        let mut app = AppEntry::binary(1, B1_APP_BIN);
        app.args = vec![
            OsString::from("--bench-cpu-ipc"),
            OsString::from(iters.to_string()),
        ];
        app.stdio = StdioMode::Piped;
        let b = Broker::start(FixedConfig {
            paths: paths.clone(),
            stores: Vec::new(),
            apps: vec![app],
            quick_escape_timeout: Duration::from_secs(5),
        })
        .unwrap();
        assert!(
            b.wait_app(1, Duration::from_secs(15))
                .unwrap()
                .unwrap()
                .success()
        );
        let (txt, err) = b.take_app_output(1);
        b.shutdown();
        let us: u64 = txt
            .split_whitespace()
            .find_map(|t| t.strip_prefix("total_us="))
            .unwrap_or_else(|| panic!("missing total_us: out={txt} err={err}"))
            .parse()
            .unwrap();
        sandboxed_us.push(us);
    }
    let (_, u_med, _) = summarize_ms("2a CPU+5000 IPC unsandboxed", &mut unsandboxed_us);
    let (_, s_med, _) = summarize_ms("2a CPU+5000 IPC full App sandbox", &mut sandboxed_us);
    let overhead_pct = ((s_med - u_med) / u_med) * 100.0;
    println!("BENCH [2a sandbox overhead]: {overhead_pct:+.2}% ({u_med:.2} ms -> {s_med:.2} ms)");

    // 2b. USER_NOTIF latency on 1,000 refused syscalls (5 runs)
    let mut notif_1000_us = Vec::new();
    for _ in 0..5 {
        let mut app = AppEntry::binary(1, B1_APP_BIN);
        app.args = vec![OsString::from("--bench-refused-1000")];
        app.stdio = StdioMode::Piped;
        app.max_refused_per_sec = None;
        let b = Broker::start(FixedConfig {
            paths: paths.clone(),
            stores: Vec::new(),
            apps: vec![app],
            quick_escape_timeout: Duration::from_secs(5),
        })
        .unwrap();
        assert!(
            b.wait_app(1, Duration::from_secs(10))
                .unwrap()
                .unwrap()
                .success()
        );
        let (txt, _) = b.take_app_output(1);
        let stats = b.app_stats(1).unwrap();
        assert_eq!(stats.total, 1000);
        b.shutdown();
        let us: u64 = txt
            .split_whitespace()
            .find_map(|t| t.strip_prefix("refused_1000_us="))
            .unwrap()
            .parse()
            .unwrap();
        notif_1000_us.push(us);
    }
    let (_, n_med_ms, n_max_ms) =
        summarize_ms("2b 1000 USER_NOTIF refused syscalls", &mut notif_1000_us);
    println!(
        "BENCH [2b USER_NOTIF per call]: median={:.2} us  max={:.2} us",
        n_med_ms, n_max_ms
    );

    // 4. Refused-syscall flooder measurement (release mode, 5 runs)
    let mut flood_meds = Vec::new();
    let mut flood_p95s = Vec::new();
    let mut flood_maxs = Vec::new();
    for _ in 0..5 {
        let mut flooder = AppEntry::binary(100, B1_APP_BIN);
        flooder.args = vec![OsString::from("--flood-syscalls")];
        flooder.stdio = StdioMode::Null;
        flooder.max_refused_per_sec = Some(1_000);

        let mut honest = AppEntry::binary(101, B1_APP_BIN);
        honest.args = vec![
            OsString::from("--honest-latency"),
            OsString::from("200"),
            OsString::from("0"),
        ];
        honest.stdio = StdioMode::Piped;

        let b = Broker::start(FixedConfig {
            paths: paths.clone(),
            stores: Vec::new(),
            apps: vec![flooder, honest],
            quick_escape_timeout: Duration::from_secs(5),
        })
        .unwrap();
        let st_f = b.wait_app(100, Duration::from_secs(5)).unwrap().unwrap();
        assert!(!st_f.success());
        assert!(b.app_stats(100).unwrap().stopped_for_flood);
        let st_h = b.wait_app(101, Duration::from_secs(10)).unwrap().unwrap();
        assert!(st_h.success());
        let (txt, _) = b.take_app_output(101);
        b.shutdown();
        let med: u64 = txt
            .split_whitespace()
            .find_map(|t| t.strip_prefix("median_us="))
            .unwrap()
            .parse()
            .unwrap();
        let p95: u64 = txt
            .split_whitespace()
            .find_map(|t| t.strip_prefix("p95_us="))
            .unwrap()
            .parse()
            .unwrap();
        let mx: u64 = txt
            .split_whitespace()
            .find_map(|t| t.strip_prefix("max_us="))
            .unwrap()
            .parse()
            .unwrap();
        flood_meds.push(med);
        flood_p95s.push(p95);
        flood_maxs.push(mx);
    }
    flood_meds.sort_unstable();
    flood_p95s.sort_unstable();
    flood_maxs.sort_unstable();
    println!(
        "BENCH [4 flooder vs honest (200 calls x 5 runs)]: median={} us  p95={} us  max={} us",
        flood_meds[2], flood_p95s[2], flood_maxs[4]
    );

    assert!(
        list_active_frt_scopes().unwrap().is_empty(),
        "leftover scopes after benchmarks!"
    );
}

#[test]
#[ignore = "Phase G 60-second idle wakeup verification (broker + 1 idle app + 1 idle store)"]
fn phase_g_idle_60s_zero_wakeups_and_zero_cpu() {
    let paths = default_paths();
    let db_dir = PathBuf::from(format!("/var/tmp/frt-idle60-db-{}", std::process::id()));
    let _ = fs::remove_dir_all(&db_dir);
    fs::create_dir_all(&db_dir).unwrap();

    // Initialize the store database once (creates space, installs app, builds index, cleans up)
    // so the idle measurement starts with a cleanly settled store rather than mid-installation.
    frt_broker::store_host::run_self_test(&db_dir).expect("pre-init store db failed");

    let mut idle_app = AppEntry::binary(1, B1_APP_BIN);
    idle_app.args = vec![OsString::from("--idle")];
    idle_app.stdio = StdioMode::Null;

    let broker = Broker::start(FixedConfig {
        paths,
        stores: vec![StoreEntry {
            name: "idle".into(),
            db_dir: db_dir.clone(),
            limits: Limits::STORE_DEFAULT,
            seed_demo: false,
            stdio: StdioMode::Null,
        }],
        apps: vec![idle_app],
        quick_escape_timeout: Duration::from_secs(5),
    })
    .expect("Broker::start failed");

    // Allow startup and initial IPC handshakes to complete cleanly before the 60 s window.
    thread::sleep(Duration::from_secs(2));

    let self_pid = std::process::id();
    let broker_tid = broker.broker_thread_tid().expect("broker TID") as u32;
    let app_pid = broker.app_pid(1).expect("app pid");
    let store_pid = broker.store_pid("idle").expect("store pid");

    // Resolve cgroup directories for app and store scopes directly from `/proc/<pid>/cgroup`.
    let app_cg = scope_cgroup_dir_from_pid(app_pid).expect("app cgroup");
    let store_cg = scope_cgroup_dir_from_pid(store_pid).expect("store cgroup");

    let broker_before = read_thread_sample(self_pid, broker_tid).expect("broker thread before");
    let app_before = snapshot_cgroup_threads(&app_cg);
    let store_before = snapshot_cgroup_threads(&store_cg);
    assert!(!app_before.is_empty(), "app cgroup must have live threads");
    assert!(
        !store_before.is_empty(),
        "store cgroup must have live threads"
    );

    println!(
        "IDLE60: monitoring 1 broker thread + {} app threads + {} store threads for 60 s...",
        app_before.len(),
        store_before.len()
    );
    thread::sleep(Duration::from_secs(60));

    let broker_after = read_thread_sample(self_pid, broker_tid).expect("broker thread after");
    let app_after = snapshot_cgroup_threads(&app_cg);
    let store_after = snapshot_cgroup_threads(&store_cg);

    let b_cpu = broker_after.cpu_ns.saturating_sub(broker_before.cpu_ns);
    let b_vol = broker_after.vol_ctxt.saturating_sub(broker_before.vol_ctxt);
    println!(
        "IDLE60 [broker] tid={} comm={} delta_cpu_ns={} delta_vol_ctxt={}",
        broker_tid, broker_after.comm, b_cpu, b_vol
    );

    let mut total_cpu = b_cpu;
    let mut total_vol = b_vol;
    let mut details = Vec::new();
    for (label, before, after) in [
        ("app", &app_before, &app_after),
        ("store", &store_before, &store_after),
    ] {
        for (k, a) in after {
            let b = before.get(k);
            let d_cpu = a.cpu_ns.saturating_sub(b.map_or(0, |x| x.cpu_ns));
            let d_vol = a.vol_ctxt.saturating_sub(b.map_or(0, |x| x.vol_ctxt));
            let d_nonvol = a.nonvol_ctxt.saturating_sub(b.map_or(0, |x| x.nonvol_ctxt));
            total_cpu += d_cpu;
            total_vol += d_vol;
            println!(
                "IDLE60 [{label}] pid={} tid={} comm={} delta_cpu_ns={} delta_vol={} delta_nonvol={}",
                a.pid, a.tid, a.comm, d_cpu, d_vol, d_nonvol
            );
            if d_cpu > 0 || d_vol > 0 {
                details.push(format!(
                    "{label}:{}:{}:cpu_ns={d_cpu},vol={d_vol}",
                    a.comm, a.tid
                ));
            }
        }
    }

    broker.shutdown();
    let _ = fs::remove_dir_all(&db_dir);
    assert!(
        list_active_frt_scopes().unwrap().is_empty(),
        "leftover scopes after 60s idle test"
    );

    assert_eq!(
        total_vol, 0,
        "idle broker/app/store woke up during 60 s: {details:?}"
    );
    assert_eq!(
        total_cpu, 0,
        "idle broker/app/store consumed CPU during 60 s: {details:?}"
    );
}

fn scope_cgroup_dir_from_pid(pid: u32) -> io::Result<PathBuf> {
    let content = fs::read_to_string(format!("/proc/{pid}/cgroup"))?;
    for line in content.lines() {
        if let Some(rel) = line.strip_prefix("0::") {
            let p = PathBuf::from("/sys/fs/cgroup").join(rel.trim_start_matches('/'));
            if p.is_dir() {
                return Ok(p);
            }
        }
    }
    // Fallback if PID is not yet migrated.
    scope_cgroup_dir("unknown", Some(pid))
}
