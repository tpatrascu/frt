"""Reproduce the planted mistakes of broker B3 phase G on Linux.

Run with python3 mistakes.py in an idle test environment. Each change must
compile and fail its designated test. Both unchanged copies run all three
test targets. Only temporary workspaces and their build products are edited.
"""

from concurrent.futures import ThreadPoolExecutor
import os
from pathlib import Path
import shutil
import subprocess
import tempfile


SUSPEND = "an_app_is_suspended_frozen_and_shown_again"
IDLE = "an_idle_store_stops_without_counting_as_a_failure"
PAUSES = "pauses_grow_and_only_a_healthy_minute_ends_them"
WRITES = "the_loop_never_writes_to_the_files_of_a_scope"
PRESSURE = "memory_comes_from_the_frozen_app_that_was_hidden_first"

# Number, target, test, expected failure text, then one or more exact edits.
# Matching the diagnostic excludes incidental failures such as startup errors.
CASES = [
    ("01", "b3", "a_call_without_an_answer_times_out_and_the_loop_sleeps_on",
     "the loop used", ("serve", "state.expire_calls(now);", "")),
    ("02", "life", SUSPEND, "right: [Freeze]",
     ("life", "if self.next_due().is_none_or(|due| due > now) {",
      "if matches!(self.state, AppState::Suspending { .. }) || self.next_due().is_none_or(|due| due > now) {")),
    ("03", "life", SUSPEND, "left: [Freeze]",
     ("life", "AppState::Suspending { .. } if number == self.number",
      "AppState::Suspending { .. } if number <= self.number")),
    ("04", "life", SUSPEND, "left: [Resume]",
     ("life", "vec![AppAction::Thaw, AppAction::Resume]", "vec![AppAction::Resume]")),
    ("05", "life", "an_app_hidden_while_it_starts_is_suspended_once_it_can_save",
     "right: [Suspend(1)]",
     ("life", "let was_hidden = self.hidden_since.is_some();",
      "if !self.connected { return vec![]; } let was_hidden = self.hidden_since.is_some();")),
    ("06", "b3", "crashes_restart_the_same_launch_twice_with_the_current_package",
     "reason: Some(Closed)",
     ("serve", "self.processes.lock().unwrap().set_app(id, process);",
      """if let Some(exit) = self.processes.lock().unwrap().app(id).and_then(|p| p.exit()) {
          process.asked_to_end(exit.reason);
      }
      self.processes.lock().unwrap().set_app(id, process);""")),
    ("07", "life", IDLE, "left: [Start(2)]",
     ("life", "self.state = State::Stopping { failed: false };",
      "self.state = State::Stopped { until: None };")),
    ("08", "b3", "scenarios::foreign_requests_cannot_start_either_store", "right: Stopped",
     ("serve", "let grant = (self.grants).active_database_grant(launch.holder, &db_id, now)?;",
      """let grant = (self.grants).active_database_grant(launch.holder, &db_id, now);
      if grant.is_none() { return Some((0, db_id)); }
      let grant = grant?;""")),
    ("09", "b3", "scenarios::channels_wait_for_reconciliation", "left: (Running,",
     ("reconcile", 'self.step("store opened");',
      'self.control.store_ready(db.id, run); self.step("store opened");')),
    ("10", "b3", "scenarios::a_late_channel_cannot_reinstate_a_revoked_grant", "local: Ok(Granted",
     ("serve", "if !self.grants.is_active(pending.grant_id, now) {", "if false {")),
    ("11", "b3", "revoking_during_a_start_wins", "left: [1, 2]",
     ("reconcile", "pub(crate) struct Start {", "pub(crate) struct Start { initial: BrokerState,"),
     ("reconcile", "Start { thread, cancelled }",
      "Start { thread, cancelled, initial: self.state.clone() }"),
     ("reconcile", "let state = self.state.clone();", "let state = self.starts[&db].initial.clone();")),
    ("12a", "life", PAUSES, "left: [Start(3)]",
     ("life", "Some(now + self.rules.pause_after(self.failures))", "Some(now)")),
    ("12b", "life", PAUSES, "left: [Start(2)]",
     ("life", "if !self.waiting.is_empty() && until.is_none_or(|u| u <= now) =>",
      "if until.is_none_or(|u| u <= now) =>")),
    ("13", "life", PAUSES, "left: [Start(3)]",
     ("life", "self.state = State::Running {", "self.failures = 0; self.state = State::Running {")),
    ("14", "life", IDLE, "right: (0, None)",
     ("life", "self.state = State::Stopping { failed: false };",
      "self.state = State::Stopping { failed: true };")),
    ("15a", "b3", "a_store_that_cannot_write_asks_to_be_opened_again", "exit status: 75",
     ("serve", "Some(crate::store_host::REOPEN_EXIT_CODE)", "Some(76)")),
    ("15b", "lib", "store_host::tests::reopening_before_the_main_thread_waits_wins_over_close",
     "left: Closed", ("store_host", "self.0.0.lock().unwrap().get_or_insert(end);",
                      "*self.0.0.lock().unwrap() = Some(end);")),
    ("16a", "life", PRESSURE, "left: [1, 2, 3]",
     ("life", ".min()\n        .map(|(_, id)| id)", ".max()\n        .map(|(_, id)| id)")),
    ("16b", "life", PRESSURE, "left: [0, 4, 5",
     ("life", "apps.filter_map(|(id, app)| Some((app.frozen_since()?, id)))",
      "apps.map(|(id, app)| (app.frozen_since(), id))")),
    ("17", "life", SUSPEND, "left: [SetLow(true)]",
     ("life", "if self.background {", "if true {")),
    ("18", "life", "an_app_with_the_right_goes_on_in_the_background", "right: [SetLow(false)]",
     ("life", "let changed = visible == was_hidden", "let changed = !visible && visible == was_hidden")),
    ("19a", "b3", "limits_of_an_app_are_kept_and_enforced", "reason: Some(OutOfMemory)",
     ("serve", "if reason != ExitReason::Crashed || self.management.is_none() {",
      "if !matches!(reason, ExitReason::Crashed | ExitReason::OutOfMemory) || self.management.is_none() {")),
    ("19b", "life", "random_crashes_match_the_full_history", "right: StayClosed",
     ("life", "if self.recent.len() == 3 {", "if false {")),
    ("20", "b3", "scenarios::revoking_during_an_offer_invalidates_it", "on an `Ok` value",
     ("offer", "if m.is_current(&offer) {", "if true {")),
    # Not in the plan: the loop writes to cgroup files itself.
    ("21a", "b3", WRITES, "the loop has written: freezing",
     ("serve", "self.orders.send(order);", "drop(order); let _ = process.set_frozen(frozen);")),
    ("21b", "b3", WRITES, "the loop has written: weight",
     ("serve", "self.orders.send(Order::Weight(Arc::clone(process)));",
      "let _ = process.write_weight();")),
    ("21c", "b3", WRITES, "the loop has written: killing",
     ("serve", "orders.send(Order::Kill(Arc::clone(process)));", "let _ = process.kill_now();")),
    ("21d", "b3", WRITES, "the loop has written: ",
     ("serve", "self.orders.send(Order::Clean(rest));", "drop(rest);")),
]


def plant(work, edits):
    for module, old, new in edits:
        path = work / f"crates/frt-broker/src/{module}.rs"
        text = path.read_text()
        if text.count(old) != 1:
            raise ValueError(f"Update the edit for {module}.rs matching {old!r}")
        path.write_text(text.replace(old, new))


def check_cleanup():
    units = subprocess.check_output(
        ["systemctl", "--user", "list-units", "frt-*.scope", "--no-legend", "--plain"],
        text=True,
    )
    homes = [p for d in ("/tmp", "/var/tmp") for p in Path(d).glob("frt-b2-*")]
    if units.strip() or homes:
        raise RuntimeError(f"Active scopes or test homes found: {units} {homes}")


def cargo(work, *args):
    env = dict(os.environ, CARGO_TARGET_DIR=str(work / "target"), TMPDIR="/tmp",
               RUST_TEST_THREADS="2", RUST_BACKTRACE="1",
               CARGO_PROFILE_DEV_DEBUG="0", CARGO_INCREMENTAL="0", CARGO_TERM_COLOR="never")
    return subprocess.run(["cargo", *args], cwd=work, env=env, text=True,
                          stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=600)


TEST = ["test", "--locked", "-p", "frt-broker"]
TARGETS = ["--lib", "--test", "life", "--test", "b3"]


def check(base, name, target=None, test=None, diagnostic=None, *edits):
    with tempfile.TemporaryDirectory(dir=base.parent, prefix=name + "-") as folder:
        work = Path(folder)
        shutil.copytree(base, work, dirs_exist_ok=True)
        plant(work, edits)
        if test:
            flags = ["--lib"] if target == "lib" else ["--test", target]
            result = cargo(work, *TEST, *flags, "--", "--exact", test)
            ok = (result.returncode == 101 and f"test {test} ... FAILED" in result.stdout
                  and diagnostic in result.stdout)
        else:
            result = cargo(work, *TEST, *TARGETS)
            ok = result.returncode == 0 and result.stdout.count("test result: ok.") == 3
        check_cleanup()
        if not ok:
            raise RuntimeError(f"{name} unexpected result\n{result.stdout}")
        print(name, "caught by " + test if test else "clean", flush=True)


def replay(base):
    check(base, "control-before")
    # These tests start no processes, so they disturb neither each other nor check_cleanup.
    with ThreadPoolExecutor(3) as pool:
        list(pool.map(lambda case: check(base, *case), [c for c in CASES if c[1] != "b3"]))
    for case in CASES:
        if case[1] == "b3":
            check(base, *case)
    check(base, "control-after")


def main():
    repo = Path(__file__).resolve().parents[4]
    target = Path(os.environ.get("CARGO_TARGET_DIR", "/var/tmp/frt/target")).resolve()
    target.mkdir(parents=True, exist_ok=True)
    check_cleanup()
    with tempfile.TemporaryDirectory(dir=target, prefix="b3-") as root:
        base = Path(root) / "base"
        base.mkdir()
        # Copy only workspace inputs. Warm the dependency cache once, then give
        # each run its own source tree and private copy of the build directory.
        subprocess.run(["cp", "-r", "Cargo.toml", "Cargo.lock", "crates", "specs", base],
                       cwd=repo, check=True)
        for args in (["build", "--locked", "-p", "frt-launch", "-p", "frt-escape"],
                     [*TEST, *TARGETS, "--no-run"]):
            result = cargo(base, *args)
            if result.returncode:
                raise RuntimeError(result.stdout)
        replay(base)


if __name__ == "__main__":
    main()
