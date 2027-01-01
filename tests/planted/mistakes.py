#!/usr/bin/env python3
"""Do the tests notice mistakes in the sync? Plants one mistake at a time and runs the tests that
should find it. The numbers up to 18 are those of the plan (plans/sync_y3_plan.md, phase H). All
others undo a correction that was made in phase H or later.

    tests/planted/mistakes.py                    all cases, then the unchanged copy
    tests/planted/mistakes.py 07 12 unchanged    only these (12 means 12a and 12b)
    tests/planted/mistakes.py --check            only whether the changes still fit the code
    tests/planted/mistakes.py --workers 2        fewer at the same time, the default is 3

Each case has its own mount namespace, with overlays over the repository and the build folder. So a
change is seen only there, and only what depends on it is built again. This needs sudo.

Do not change the repository while it runs, because the copies lie on top of it. The builds are in
~/.cache/frt-planted, or in $FRT_PLANTED. They take many gigabytes, and can be deleted at any time.

"found" only means that some test has failed. Read the names: it counts only if the test is about
this mistake, and has not just exceeded a time limit on a busy computer.
"""
import argparse, os, shlex, subprocess, sys, time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
FOLDER = Path(os.environ.get("FRT_PLANTED") or Path.home() / ".cache/frt-planted").resolve()
TARGET, LOGS = FOLDER / "target", FOLDER / "logs"
# On a disk, because an overlay cannot lie on one that is itself an overlay, and /tmp can be memory.
WORK = FOLDER / "work"

CRATES = ["frt-sim", "frt-sync", "frt-store", "frt-net", "frt-broker", "frt-sandbox"]
# Less optimization for our own crates, or each case builds for minutes.
BUILD = ["--locked", "--release"]
BUILD += [x for p in CRATES for x in ("--config", f"profile.release.package.{p}.opt-level=1")]
BUILD += [x for p in [*CRATES, "frt-escape"] for x in ("-p", p)]
# cargo test does not build the programs of other packages, and frt-launch installs the filter.
PROGRAMS = ["cargo", "build", *BUILD, "-p", "frt-launch", "--bins"]

NET, SYNC, STORE = "crates/frt-net/src/", "crates/frt-sync/src/", "crates/frt-store/src/"
BROKER, BOX = "crates/frt-broker/src/", "crates/frt-sandbox/src/"

# Name, targets of cargo test, filters, edits (file, old, new).
LIB = ["--lib"]
CASES = [
    ("01", LIB, ["endpoint"], [(NET + "endpoint.rs", "Endpoint::builder(presets::Minimal)", "Endpoint::builder(presets::N0)")]),
    ("02a", ["--test", "two_stores"], [], [(STORE + "writer.rs", "            let saved = (ready.tx).save(", "            self.sync.saved(space, ready.computed.number());\n            let saved = (ready.tx).save(")]),
    ("03", LIB, ["links"], [
        (NET + "links.rs", "if voice.device != wire.from || !is_meant || known {", "if !is_meant || known {"),
        (NET + "links.rs", "let mut own = voices.iter().filter(|voice| voice.device == wire.from);", "let mut own = voices.iter();")]),
    ("04", LIB, ["links"], [(NET + "links.rs", "if !self.is_invited(now) || strangers > self.rules.strangers {", "if strangers > self.rules.strangers {")]),
    ("05", LIB, ["links"], [(NET + "links.rs", "        if status == Some(JoinStatus::Refused) {\n            // Not the message", "        if !exists {\n            // Not the message")]),
    ("06", LIB, ["members_tests"], [
        (SYNC + "ordered.rs", "                records.new_keys.insert(tag, Some(key));\n", "                let _ = (tag, key);\n"),
        (SYNC + "exchange.rs", "    received_removal: Option<RemovedNotice>,\n", "    received_removal: Option<RemovedNotice>,\n    kept: BTreeMap<SpaceTag, EpochKey>,\n"),
        (SYNC + "exchange.rs", "            received_removal: None,\n", "            received_removal: None,\n            kept: BTreeMap::new(),\n"),
        (SYNC + "exchange.rs", "        let known = self.known(tx, &meta)?;\n        let mut epochs = tx.epochs()?;\n        let (new_key, notices) = match rotation.clone() {\n            Some(rotation) => (Some(rotation.key), rotation.notices),\n",
         "        let known = self.known(tx, &meta)?;\n        let mut epochs = tx.epochs()?;\n        if let (Some(tag), Some(rotation)) = (op.op.new_tag(), &rotation) {\n            self.kept.insert(tag, rotation.key.clone());\n        }\n        let (new_key, notices) = match rotation.clone() {\n            Some(rotation) => (Some(rotation.key), rotation.notices),\n"),
        (SYNC + "exchange.rs", "        let keys = tx.new_keys()?;\n        if keys.is_empty() {\n            return Ok(None);\n        }\n        let first = (tx.outbox()?", "        let keys = &self.kept;\n        if keys.is_empty() {\n            return Ok(None);\n        }\n        let first = (tx.outbox()?")]),
    ("07", ["--test", "two_stores", "--test", "failed_sync", "--test", "joining"], [], [(STORE + "sync.rs", "        session.set_now_ms(self.now_ms());\n        let mut left = MAX_RACES;", "        let mut left = MAX_RACES;")]),
    ("08", LIB, ["contact", "members_tests"], [(SYNC + "contact.rs", "known.number < self.number", "known.number != self.number")]),
    ("09a", LIB, ["contact", "members_tests", "exchange"], [(SYNC + "exchange.rs", "                && contact.verify().is_ok()\n", "")]),
    ("09b", LIB, ["links"], [(NET + "links.rs", "        contact.verify()?;\n        Ok(Self {", "        Ok(Self {")]),
    ("10", LIB, ["links"], [
        (NET + "links.rs", "if together && is_first && other.dialed != dialed && !by_smaller {", "if false && together && is_first && other.dialed != dialed && !by_smaller {"),
        (NET + "links.rs", "            replaced = self.remove_link(old).reached;\n            out.push(Action::Close(old));\n", "")]),
    ("11", LIB, ["links"], [(NET + "links.rs", "self.peers[&link.peer].failures.saturating_add(1)", "1")]),
    ("12a", LIB, ["links"], [(NET + "links.rs", "Ok(bytes) if (1..=most).contains(&bytes) =>", "Ok(bytes) if bytes > 0 && most > 0 =>")]),
    ("12b", ["--lib", "--bin", "frt-sim"], ["no_memory_is_reserved"], [
        (NET + "wire.rs", "    let (room, granted) = oneshot::channel();\n    let offer = Heard::Offered { bytes, room };", "    let mut content = vec![0; bytes as usize];\n    let (room, granted) = oneshot::channel();\n    let offer = Heard::Offered { bytes, room };"),
        (NET + "wire.rs", "    let message = granted.await.ok()?;\n    let mut content = vec![0; bytes as usize];\n", "    let message = granted.await.ok()?;\n")]),
    ("13", ["--test", "sync"], ["a_store_that_has_ended"], [(BROKER + "serve.rs", "            && let is_busy = self.is_busy_away(db)\n            && let Some(life) = self.lives.get_mut(&db)\n        {\n            let used = !entry", "            && let is_busy = self.sync.is_some()\n            && let Some(life) = self.lives.get_mut(&db)\n        {\n            let used = !entry")]),
    ("14", LIB, ["links"], [(NET + "links.rs", "        entry.haves.clear();\n        entry.owed = None;", "        entry.owed = None;")]),
    ("15a", LIB, ["snapshot"], [(SYNC + "snapshot.rs", "        drop_slot(store.db())?;\n        remove(&path)?;\n        Ok(Self {", "        Ok(Self {")]),
    ("15b", LIB, ["snapshot", "join"], [(SYNC + "snapshot.rs", "                cleanup_partial_join(store, space)?;\n                remove(&file.path())?;\n", "")]),
    ("15c", LIB, ["snapshot"], [(SYNC + "snapshot.rs", "        let dropped = drop_slot(store.db());\n", "        let dropped: Result<()> = Ok(());\n")]),
    ("16", LIB, ["snapshot"], [(SYNC + "snapshot.rs", "        if !is_member(store, space, device)? {", "        if self.copy.is_none() && !is_member(store, space, device)? {")]),
    ("17a", ["--test", "escape"], ["sync"], [(BOX + "profiles.rs", "        SyscallRule::SocketUdpAndRoute,\n        \"Open UDP", "        SyscallRule::SocketIpAndNetlink,\n        \"Open UDP")]),
    ("17b", ["--test", "escape"], ["sync"], [(BOX + "landlock.rs", "let handled_net = if cfg.profile == Profile::Server {", "let handled_net = if matches!(cfg.profile, Profile::Server | Profile::Sync) {")]),
    ("18", ["--test", "two_stores"], [], [(STORE + "sync.rs", "        let session = working\n            .spaces\n            .get_mut(&space)\n            .map(|space| &mut space.session);\n        let session = session.ok_or_else(|| no_space(space))?;\n        session.set_now_ms(", "        if lock(&self.shared).spaces.values().any(|known| known.state.stopped.is_some()) {\n            return Err(Error::Raced);\n        }\n        let session = working\n            .spaces\n            .get_mut(&space)\n            .map(|space| &mut space.session);\n        let session = session.ok_or_else(|| no_space(space))?;\n        session.set_now_ms(")]),
    # From here on, each case undoes a correction of phase H.
    ("19", ["--test", "joining"], ["the_host_stays"], [(STORE + "outside.rs", "        && !sync.has_contact(number, join.invitation.owner_device)\n", "        && false\n")]),
    ("20", LIB, ["members_tests"], [(SYNC + "exchange.rs", "                if removals.contains_key(&device) {\n", "                if false && removals.contains_key(&device) {\n")]),
    ("21", ["--test", "sync"], ["a_service_that_was_taken_over"], [(BROKER + "serve/sync.rs", "        if sync.needed.insert(db) {\n", "        sync.needed.insert(db);\n        {\n")]),
    ("22", LIB, ["endpoint"], [(NET + "endpoint.rs", "    let end = Instant::now() + BUSY;\n", "    let end = Instant::now();\n")]),
    ("23", ["--test", "two_stores"], ["nobody_is_told"], [(STORE + "sync.rs", "        let removals = removals.filter(|(device, _)| !is_member(device));\n", "")]),
    ("24", ["--test", "joining"], ["leaves"], [(STORE + "outside.rs", "            Some(State::Leave { .. }) => leave_without_invitation(sync, spaces, number),\n", "            Some(State::Leave { .. }) => has_left(sync, spaces, number),\n")]),
    ("25", LIB, ["links"], [(NET + "links.rs", "if space.is_some_and(|space| space.has_joined) {", "if false && space.is_some_and(|space| space.has_joined) {")]),
    ("26", LIB, ["links"], [(NET + "links.rs", "                state.admitted.remove(&voice);\n", "                let _ = voice;\n")]),
    ("28", LIB, ["links"], [(NET + "links.rs", "let is_host = dialed && self", "let is_host = false && self")]),
    ("29", LIB, ["outside"], [(SYNC + "outside.rs", "self.is_done_by(notice) || (can_help && self.is_about_this(notice))", "self.is_done_by(notice) || (can_help && false)")]),
    ("27", LIB, ["links"], [(NET + "links.rs", "            entry.spaces.retain(|number, _| all.contains(number));\n", "")]),
    ("31", LIB, ["links"], [(NET + "links.rs", "if database.is_none_or(|database| !database.is_running()) {", "if false && database.is_none_or(|database| !database.is_running()) {")]),
    ("32", LIB, ["links"], [(NET + "links.rs", "expect(\"still open\").quiet = Some(until);", "expect(\"still open\").quiet = Some(until).filter(|_| false);")]),
    ("33", LIB, ["node::tests::a_partner_that_leaves_one"], [(NET + "node.rs", "VecDeque::from(self.links.for_stores(actions))", "VecDeque::from(actions)")]),
    ("34", LIB, ["links"], [(NET + "links.rs", "        if !crashed {\n            self.speak_for(database, now, &mut out);\n        }\n", "")]),
    ("35", LIB, ["links"], [(NET + "links.rs", "                        link.unheard.extend(voices);\n", "                        let _ = (link, voices);\n")]),
    ("36", LIB, ["links"], [(NET + "links.rs", "if link.admitted.contains(voice) && !link.outdated.contains(voice) {", "if link.admitted.contains(voice) {")]),
    ("37", LIB, ["links"], [(NET + "links.rs", "        self.remind_late(now, &mut out);\n", "")]),
    ("38", ["--test", "two_stores"], ["what_was_ignored"], [(STORE + "sync.rs", "        self.remember_ignored(working, space);\n", "")]),
    ("39", LIB, ["links"], [(NET + "links.rs", "let requests = if is_stranger {", "let requests = if is_stranger || true {")]),
    ("40", LIB, ["announce"], [(NET + "announce.rs", "self.pause = if saves { SAVING }", "self.pause = if false && saves { SAVING }")]),
    ("41", ["--test", "joining"], ["many_join"], [(STORE + "copies.rs", "        if is_busy {\n", "        if false && is_busy {\n")]),
    ("42", LIB, ["snapshot_tests::a_device_that_is_gone"], [(SYNC + "snapshot.rs", "|copy| !own(copy) && is_left(copy)", "|copy| false && !own(copy) && is_left(copy)")]),
    ("43", LIB, ["links"], [(NET + "links.rs", "                    link.unheard.extend(missed);\n", "                    drop(missed);\n")]),
    ("44", LIB, ["node::tests::a_connection_ends_at_once"], [(NET + "wire.rs", "own.contains(&ip.to_canonical())", "own.contains(&ip.to_canonical()) || true")]),
    ("45", LIB, ["announce"], [(NET + "announce.rs", "    program.push(does(end, 0, 0));\n", "    program.push(does(end, 0, u32::MAX));\n")]),
]

# What each case does wrong.
WHAT = {
    "01": "use the servers of iroh",
    "02a": "tell others of a change before its commit",
    "03": "do not check that the author of a message belongs to the connection",
    "04": "listen to strangers while no invitation is open",
    "05": "answer an expired invitation differently from an unknown one",
    "06": "keep packed epoch keys only in memory",
    "07": "never set the clock of the limits",
    "08": "accept a contact with a lower number",
    "09a": "a store accepts a contact with a wrong signature",
    "09b": "the service accepts a contact with a wrong signature",
    "10": "keep both connections if both sides began",
    "11": "start the pauses again after each failure",
    "12a": "allow any length of a message",
    "12b": "reserve the memory before the length is checked",
    "13": "count the channel of the service as use of a store",
    "14": "trust the last Have after a store has crashed",
    "15a": "leave the slot and the file of a donor that was killed",
    "15b": "leave the rows and the file of a join that was interrupted",
    "15c": "leave the slot after a snapshot was written",
    "16": "check membership only before the first part of a snapshot",
    "17a": "allow TCP in the system call filter of the service",
    "17b": "allow TCP in the Landlock rules of the service",
    "18": "let one space that has stopped hold up the others",
    "19": "let the host of a new member go before its own contact is here",
    "20": "forget the connection key of a removed device",
    "21": "let the service ask for the same store without a limit",
    "22": "do not wait for the old port after a change of the network",
    "23": "tell a device of its removal before the home has confirmed it",
    "24": "take a refused invitation for the answer to leaving",
    "25": "do not let a joined device speak to a host that has refused its invitation",
    "26": "do not let a store ask again after it was started again",
    "27": "keep spaces in the service that are gone in the store",
    "28": "say other things to a host before it has answered",
    "29": "do not believe a new owner while leaving, if a known one passes it on",
    "31": "do not repeat a refusal that a sleeping store has missed",
    "32": "do not wait for the answer of a host at all",
    "33": "do not tell the store that a device is still reached for another space",
    "34": "say nothing for a store that ends without a word",
    "35": "forget that a store has missed a message",
    "36": "do not go on with a join after the store has ended",
    "37": "do not repeat a removal notice that came too early",
    "38": "never speak again to a partner whose messages were ignored because of the limit",
    "39": "partners count as strangers when they ask again",
    "40": "announce as often on battery as always",
    "41": "forget who waits for a copy while another device gets one",
    "42": "let a device that has stopped joining keep its copy while others wait",
    "43": "do not greet for a store that ended before it heard of a connection",
    "44": "keep a connection whose address is gone",
    "45": "wake up for announcements of strangers",
}

# All tests that any case uses.
UNCHANGED = ("unchanged", ["--lib", "--bin", "frt-sim", "--test", "two_stores", "--test", "joining",
                           "--test", "sync", "--test", "failed_sync", "--test", "escape"], [], [])


def changed(edits):
    """The changed files, or an error if an edit does not fit exactly once."""
    files = {}
    for file, old, new in edits:
        text = files.get(file) or (REPO / file).read_text()
        if text.count(old) != 1:
            raise ValueError(f"{file}: {text.count(old)} times {old[:60]!r}")
        files[file] = text.replace(old, new)
    return files


def remove(folder):
    # The overlay leaves a folder of root behind.
    subprocess.run(["sudo", "rm", "-rf", "--", str(folder)], check=True)


def run(case):
    name, targets, filters, edits = case
    try:
        files = changed(edits)
    except ValueError as err:
        return name, "DOES NOT FIT", str(err), 0
    base = WORK / name
    remove(base)
    for part in ("repo", "repo-work", "target", "target-work"):
        (base / part).mkdir(parents=True)
    for file, text in files.items():
        out = base / "repo" / file
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text(text)

    command = shlex.join(["cargo", "test", *BUILD, *targets, "--no-fail-fast", "--", *filters])
    if {"sync", "escape"} & set(targets):
        command = shlex.join(PROGRAMS) + " && " + command
    env = {key: os.environ[key] for key in ("HOME", "PATH", "XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS")
           if key in os.environ}
    env |= {"CARGO_BUILD_JOBS": "6", "CARGO_TARGET_DIR": str(TARGET)}
    overlay = lambda lower, part: shlex.join(
        ["mount", "-t", "overlay", "overlay", "-o",
         f"lowerdir={lower},upperdir={base / part},workdir={base / (part + '-work')}", str(lower)])
    as_user = ["setpriv", f"--reuid={os.getuid()}", f"--regid={os.getgid()}", "--init-groups",
               "env", *(f"{key}={value}" for key, value in env.items()),
               "timeout", "1500", "bash", "-c", command]
    script = "\n".join(["set -e", overlay(TARGET, "target"), overlay(REPO, "repo"),
                        shlex.join(["cd", str(REPO)]), "exec " + shlex.join(as_user)])

    log = LOGS / f"{name}.txt"
    begin = time.time()
    with open(log, "w") as out:
        code = subprocess.run(["sudo", "unshare", "-m", "--propagation", "private", "bash", "-c", script],
                              stdout=out, stderr=subprocess.STDOUT).returncode
    took = time.time() - begin
    remove(base)
    lines = log.read_text(errors="replace").splitlines()
    failed = sorted({l.split()[1] for l in lines if l.startswith("test ") and l.endswith("FAILED")})
    passed = sum(l.startswith("test ") and l.endswith(" ok") for l in lines)
    if any("could not compile" in l or l.startswith("error[") for l in lines):
        state = "DOES NOT COMPILE"
    elif failed:
        state = "FAILED" if case is UNCHANGED else "found"
    elif code == 0 and passed:
        state = "passed" if case is UNCHANGED else "NOT FOUND"
    else:
        state = f"CODE {code}"
    what = f"{passed} passed" + (f", failed: {', '.join(failed)}" if failed else "")
    return name, state, what, took


def main():
    args = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    args.add_argument("cases", nargs="*")
    args.add_argument("--check", action="store_true")
    args.add_argument("--workers", type=int, default=3)
    args = args.parse_args()

    assert WHAT.keys() == {name for name, *_ in CASES}
    known = [*CASES, UNCHANGED]
    for wanted in args.cases:
        if not any(name.startswith(wanted) for name, *_ in known):
            sys.exit(f"there is no case {wanted}")
    cases = [c for c in known if not args.cases or any(c[0].startswith(w) for w in args.cases)]

    if args.check:
        bad = 0
        for name, _, _, edits in cases:
            try:
                changed(edits)
            except ValueError as err:
                bad += 1
                print(f"{name:10} {err}")
        print(f"{len(cases) - bad} of {len(cases)} fit")
        sys.exit(bad > 0)

    if FOLDER == REPO or REPO in FOLDER.parents:
        sys.exit("the builds must not be inside the repository, or one overlay hides the other")
    for folder in (TARGET, WORK, LOGS):
        folder.mkdir(parents=True, exist_ok=True)
    print("building what all cases share", flush=True)
    env = os.environ | {"CARGO_TARGET_DIR": str(TARGET)}
    for command in (PROGRAMS, ["cargo", "test", *BUILD, "--no-run"]):
        subprocess.run(command, cwd=REPO, env=env, check=True)

    good = True
    def report(result):
        nonlocal good
        name, state, what, took = result
        good &= state in ("found", "passed")
        print(f"{name:10} {state:17} {took:5.0f} s  {WHAT.get(name, 'nothing is changed')}\n{'':37}{what}", flush=True)

    with ThreadPoolExecutor(args.workers) as pool:
        for result in pool.map(run, [c for c in cases if c is not UNCHANGED]):
            report(result)
    # Alone, or its tests with tight time limits could fail because of the others.
    if UNCHANGED in cases:
        report(run(UNCHANGED))
    print(f"logs: {LOGS}")
    sys.exit(not good)


if __name__ == "__main__":
    main()
