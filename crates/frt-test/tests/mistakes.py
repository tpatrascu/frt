"""Plant the 16 mistakes of phase G of the plan for apps A2, each in a copy.

    python3 crates/frt-test/tests/mistakes.py [folder] [case ...]

Each mistake must compile and fail its test with the expected text, so that a test which fails for
another reason does not count. The unchanged copy passes all of them, before and after. Only the
copies in the folder are changed, which is ~/.cache/frt-mistakes if there is no other one. They keep
what is compiled for the next time.
"""

from concurrent.futures import ThreadPoolExecutor
import os
from pathlib import Path
import re
import subprocess
import sys

REPO = Path(__file__).resolve().parents[3]

# The random projects for `frt build`.
PROJECTS = ("frt-cli", ["--test", "random"], "a_few_random_projects_need_exactly_what_they_use")
TWO = ("frt-test", ["--test", "two_devices"])
SHUFFLED = ("frt-test", ["--test", "shuffling"])
APP = ["--features", "in-process-store"]
REMOTE = ("frt-app", [*APP, "--test", "remote"])
WORLD = "crates/frt-test/src/world.rs"

# Columns that occur only in a condition.
FORGET = [
    ("crates/frt-app-schema/src/used.rs",
     "    used(schema, &query, |schema| {\n        let sources",
     "    let shown = sql.split(\" WHERE \").next().unwrap_or(sql).to_owned();\n"
     "    let forget = |mut used: Used| {\n"
     "        used.values_mut().for_each(|all| all.retain(|column| shown.contains(&**column)));\n"
     "        used\n    };\n"
     "    used(schema, &query, |schema| {\n        let sources"),
    ("crates/frt-app-schema/src/used.rs",
     "        Ok(vec![Plan::Known(format!(\"{bound:?}\"))])\n    })\n}",
     "        Ok(vec![Plan::Known(format!(\"{bound:?}\"))])\n    })\n    .map(forget)\n}"),
]

# Worker, name, test, expected text, then edits: file, old text (which occurs once), new text.
CASES = [
    ("cli", "01 leave out the mark of a setter", PROJECTS, "instead of",
     ("crates/frt-app-macros/src/schema.rs",
      "pub fn #name(&mut self, #argument) {\n                #mark\n                let value: #owned = #value;\n                self.0.set(",
      "pub fn #name(&mut self, #argument) {\n                let value: #owned = #value;\n                self.0.set(")),
    ("cli", "02 forget columns that occur only in a condition", PROJECTS, "it is refused",
     *FORGET),
    ("cli", "03a take the needs from a debug build", PROJECTS, "the linker has kept code",
     ("crates/frt-cli/src/program.rs", '"--profile", PROFILE]', '"--profile", "dev"]')),
    ("cli", "03b the same, and nobody looks for unused code", PROJECTS, "instead of",
     ("crates/frt-cli/src/program.rs", '"--profile", PROFILE]', '"--profile", "dev"]'),
     ("crates/frt-cli/src/program.rs", "if program.has_unused {", "if false {")),
    ("cli", "04 number queries in the order of the program", PROJECTS, "the live queries are not",
     ("crates/frt-items/src/program.rs",
      "live: list(sorted(&self.live)),",
      "live: {\n                let mut all: Vec<_> = self.live.iter().collect();\n"
      "                all.sort_by_key(|query| &query.place);\n"
      "                let mut texts: Vec<Sql> = Vec::new();\n"
      "                for query in all {\n                    if !texts.contains(&query.sql) {\n"
      "                        texts.push(query.sql.clone());\n                    }\n                }\n"
      "                texts\n            },")),
    ("cli", "05 check with more rights than the package names",
     ("frt-cli", ["--bins"], "check::tests::a_package_is_checked_with_exactly_its_own_rights"),
     "called `Result::unwrap_err()` on an `Ok` value",
     ("crates/frt-cli/src/check.rs",
      "        table: table.table,\n        read: table.read,",
      "        read: schema.table(&table.table).unwrap().columns.iter().map(|c| c.name.clone()).collect(),\n"
      "        table: table.table,"),
     ("crates/frt-cli/src/check.rs", "delete: table.delete,", "delete: true,")),
    ("cli", "06 sign before the check", PROJECTS, "it is refused, but there is a package",
     # Without another mistake, the macros have refused everything before.
     *FORGET,
     ("crates/frt-cli/src/build.rs", "        check::package(&schema.tables, declared, used)?;\n",
      "        late.push(check::package(&schema.tables, declared, used));\n"),
     ("crates/frt-cli/src/build.rs", "    let manifest = manifest(&project, publisher, &databases);\n",
      "    let manifest = manifest(&project, publisher, &databases);\n    let mut late = Vec::new();\n"),
     ("crates/frt-cli/src/build.rs", "    lock.write(folder)?;\n",
      "    late.into_iter().collect::<Result<Vec<()>>>()?;\n    lock.write(folder)?;\n")),
    ("cli", "07 print the key in an error",
     ("frt-cli", ["--test", "key"], "a_key_survives_a_backup_and_is_never_shown"), "key.rs:127",
     ("crates/frt-cli/src/key.rs", 'format!("{path} is damaged. Restore your backup")',
      'format!("{path} is damaged. Restore your backup: {text}")')),
    ("test", "08 `settle` ends while a timer is due",
     (*TWO, "a_rule_is_checked_after_every_message"), "this must fail",
     (WORLD, "            let Some((due, next)) = next else {",
      "            let is_early = |next: &(u64, Next)| {\n"
      "                until.is_none() && matches!(next.1, Next::Timer(_)) && next.0 > self.now.get()\n"
      "            };\n            let next = next.filter(|next| !is_early(next));\n"
      "            let Some((due, next)) = next else {")),
    ("test", "09 `conflicts` counts changes that are only waiting",
     (*TWO, "a_waiting_change_is_no_conflict"), "t.conflicts(&bob).is_empty()",
     (WORLD, "                found.push(Conflict::new(&self.schema, id, refusal, command));\n            }\n",
      "                found.push(Conflict::new(&self.schema, id, refusal, command));\n            }\n"
      "            let state = self.state(at, space);\n"
      "            for number in state.confirmed_through + 1..=state.own_last {\n"
      "                let command = node.commands.borrow().get(&(space, number)).cloned();\n"
      "                found.push(Conflict::new(&self.schema, (space, number), None, command));\n"
      "            }\n")),
    ("test", "10 use the real clock at one place",
     (*TWO, "time_passes_only_when_the_test_says_so"), "a contact at",
     (WORLD, "clock: Clock::Manual(Arc::clone(&node.clock)),",
      "clock: if at == 0 { Clock::Manual(Arc::clone(&node.clock)) } else { Clock::System },")),
    ("test", "11 connect a device again that the test has disconnected",
     (*SHUFFLED, "disturbances_do_not_contradict_the_test"), "disconnected failed in run",
     (WORLD, "                    self.broken.borrow_mut().remove(&pair);\n",
      "                    self.broken.borrow_mut().remove(&pair);\n"
      "                    self.node(pair.0).connected.set(true);\n"
      "                    self.node(pair.1).connected.set(true);\n")),
    ("test", "12 lose a message instead of a connection",
     (*SHUFFLED, "other_seeds_give_other_messages"), "that Ana has never confirmed",
     (WORLD, "            self.broken.borrow_mut().insert(pair(from, to), until);\n",
      "            let _ = until;\n"),
     (WORLD, "            // This also loses all others that are on their way.\n            self.renew_links();\n", "")),
    ("test", "13 leave out a disturbance that was necessary",
     ("frt-test", ["--lib"], "shrink::tests::exactly_the_necessary_ones_remain"), "left: {4}",
     ("crates/frt-test/src/shrink.rs", "            Ok(None) if size == 1 => break,",
      "            Ok(None) if size == 1 => {\n                all.pop_first();\n                break;\n            }")),
    ("test", "14 pass a test although `same_everywhere` could not run",
     (*TWO, "everybody_must_be_connected_to_have_the_same_rows"), "this must fail",
     (WORLD, "                let name = self.name(at);\n                assert!(\n                    at == space.home",
      "                if at != space.home && !self.can_meet(at, space.home) {\n                    continue;\n                }\n"
      "                let name = self.name(at);\n                assert!(\n                    at == space.home")),
    ("app", "15 give a region back while a table still reads it",
     ("frt-app", [*APP, "--lib"], "table_tests::a_batch_is_not_released_while_the_worker_reads_it"),
     "the worker still needs it",
     ("crates/frt-app/src/chunk.rs",
      "        let lease = batch.id.map(|id| {\n            Arc::new(Lease {\n                id,\n                releases: Arc::clone(releases),\n            })\n        });",
      "        let lease = None;\n        if let Some(id) = batch.id {\n            drop(Lease { id, releases: Arc::clone(releases) });\n        }")),
    ("app", "16a repeat a command after `Busy` that was saved",
     (*REMOTE, "a_batch_keeps_its_number_until_somebody_answers"), "((77, 2), (77, 3))",
     ("crates/frt-app/src/remote.rs",
      "                    is_sent = true;\n                    continue;",
      "                    return Err(StoreError::Busy);")),
    ("app", "16b the same, after the store has ended",
     (*REMOTE, "every_command_is_saved_once_although_stores_end"), "remote.rs:420",
     ("crates/frt-app/src/remote.rs",
      "                    is_sent = true;\n                    link.give_up();",
      "                    link.give_up();\n                    return Err(StoreError::Busy);")),
]


# The random programs of `app-world` find these too, because their model knows nothing of the library.
MODEL = ("frt-sim", ["--bins"], "app_world::tests::random_tests_agree_with_the_model")
MODEL_SAYS = {
    "08": "is at rest",
    "09": "conflicts of device",
    "11": "is not connected, but shows something new",
    "12": "is at rest, but not confirmed",
}
for worker, name, _, _, *edits in [case for case in CASES if case[1][:2] in MODEL_SAYS]:
    name = f"{name[:2]}m the same, found by random programs"
    CASES.append((worker, name, MODEL, MODEL_SAYS[name[:2]], *edits))


def cargo(work, package, flags, test=None):
    env = dict(os.environ, CARGO_TARGET_DIR=str(work / "target"), CARGO_TERM_COLOR="never",
               CARGO_PROFILE_DEV_DEBUG="0", CARGO_INCREMENTAL="0", CARGO_BUILD_JOBS="4")
    env.pop("RUSTFLAGS", None)
    which = ["--exact", test] if test else []
    command = ["cargo", "test", "--offline", "--no-fail-fast", "-p", package, *flags,
               "--", "--test-threads", "4", *which]
    ran = subprocess.run(command, cwd=work, env=env, text=True, timeout=3600,
                         stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    return ran.returncode, ran.stdout


def copy(work):
    """The sources of the repository. A file with an older time would not be compiled again."""
    for name in ("Cargo.toml", "Cargo.lock", "crates", "specs"):
        command = ["rsync", "-r", "--checksum", "--delete", REPO / name, work]
        subprocess.run([str(part) for part in command], check=True)


def plant(work, edits):
    before = {}
    for name, old, new in edits:
        path = work / name
        text = path.read_text()
        if text.count(old) != 1:
            raise ValueError(f"{name} has this {text.count(old)} times: {old!r}")
        before.setdefault(path, text)
        path.write_text(text.replace(old, new))
    return before


def failures(out):
    return sorted(set(re.findall(r"^test (\S+)(?: - should panic)? \.\.\. FAILED$", out, re.M)))


def work_on(root, worker, cases):
    work = root / worker
    work.mkdir(parents=True, exist_ok=True)
    copy(work)
    lines = []

    def say(line):
        lines.append(line)
        print(line, flush=True)

    def unchanged(when):
        tests = {(case[2][0], tuple(case[2][1]), *case[2][2:]) for case in cases}
        for package, flags, *test in sorted(tests):
            code, out = cargo(work, package, list(flags), *test)
            if code or "test result: ok. 0 passed; 0 failed" in out and test:
                (work / "unchanged.txt").write_text(out)
                say(f"FAIL  the unchanged copy {when}: {package} {test} {failures(out)}")
                return
        say(f"ok    the unchanged copy {worker} {when}: {len(tests)} programs pass")

    unchanged("before")
    for _, name, test, expected, *edits in cases:
        before = plant(work, edits)
        try:
            code, out = cargo(work, test[0], test[1], *test[2:])
        finally:
            for path, text in before.items():
                path.write_text(text)
        (work / f"{name.split()[0]}.txt").write_text(out)
        found = failures(out)
        if code and found and expected in out:
            say(f"found {name}: {', '.join(found)}")
        else:
            say(f"FAIL  {name}: exit {code}, {found}, see {work}/{name.split()[0]}.txt")
    unchanged("after")
    return lines


def main():
    root, wanted = Path.home() / ".cache/frt-mistakes", sys.argv[1:]
    if wanted and "/" in wanted[0]:
        root = Path(wanted.pop(0))
    cases = [case for case in CASES if not wanted or case[1].split()[0] in wanted]
    workers = sorted({case[0] for case in cases})
    with ThreadPoolExecutor(3) as pool:
        run = lambda worker: work_on(root, worker, [case for case in cases if case[0] == worker])
        lines = sum(pool.map(run, workers), [])
    wrong = [line for line in lines if line.startswith("FAIL")]
    print(f"{len(cases)} mistakes, {len(wrong)} problems")
    sys.exit(bool(wrong))


if __name__ == "__main__":
    main()
