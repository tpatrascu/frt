# Audit of `fea2391` · server o1 phase E: installing, updating and monitoring a server

Commit of 2027-01-01, range `fea2391^..fea2391`. Line numbers refer to this commit unless noted. HEAD is `7489f99`.

## 1. Executive summary and verdict

**Needs Remediation** · 1 High · 6 Medium · 10 Low

The service and the container can be installed by following one page, `check` shows whether a server works, the numbers contain no keys, and an update while 100 devices are writing loses nothing. But the third way, running only the program, never works as the page describes it (F-001). The other gaps are at the edges: the setting `contact` has no effect (F-002), a server with an IPv6 address as its name cannot be reached by anybody (F-003), a code can still contain `0.0.0.0` (F-004), the page for users leaves out some things that the server keeps (F-005), and if the disk is full, neither the log nor the numbers say so (F-006).

| ID | Severity | Finding | Location |
| --- | --- | --- | --- |
| F-001 | High | The third way of installing does not work: the server cannot start with a relative folder | `crates/frt-server/src/main.rs:306` |
| F-002 | Medium | The setting `contact` has no effect | `crates/frt-server/src/lib.rs:131` |
| F-003 | Medium | With an IPv6 address as `name`, nobody can connect | `crates/frt-server/src/config.rs:151` |
| F-004 | Medium | A code can still contain 0.0.0.0 or an old address | `crates/frt-server/src/config.rs:156` |
| F-005 | Medium | The page for users leaves out things that the server keeps | `docs/server_privacy.md:15` |
| F-006 | Medium | If the disk is full, neither the log nor the numbers say so | `crates/frt-server/src/engine.rs:1144` |
| F-007 | Medium | Several promises could break without a failing test | `crates/frt-server/tests/operation.rs:407` |
| F-008 | Low | After a check from a computer whose clock is ahead, all others fail | `crates/frt-server/src/check.rs:88` |
| F-009 | Low | An interrupted check leaves its space behind, and a check can push out a real change | `crates/frt-server/src/check.rs:119` |
| F-010 | Low | If only the program runs, other users of the computer can read the IP addresses | `crates/frt-server/src/main.rs:306` |
| F-011 | Low | An account can be created without its code | `crates/frt-server/src/main.rs:401` |
| F-012 | Low | In a container, a command can open the database while the server starts | `crates/frt-server/src/admin.rs:318` |
| F-013 | Low | An error that stays restarts the service forever, and nobody is told | `crates/frt-server/server.service:13` |
| F-014 | Low | A few idle connections block the numbers, and any web page can ask for them | `crates/frt-server/src/watch.rs:303` |
| F-015 | Low | Settings that cannot be right are accepted | `crates/frt-server/src/config.rs:234` |
| F-016 | Low | Some steps and sentences of the page are missing or wrong | `docs/server.md:152` |
| F-017 | Low | Small gaps in the container and in `bundle.sh` | `crates/frt-server/Containerfile:3` |

## 2. Subsystem slice map

| Slice | Changed files (lines) | Requirements |
| --- | --- | --- |
| `sub:operation` | `crates/frt-server/src/{admin,check,client,config,engine,lib,main,node,setup,watch}.rs`, `crates/frt-box/src/lib.rs`, `crates/frt-server/tests/operation.rs` | R-02 to R-04, R-07 to R-10 |
| `sub:packaging` | `crates/frt-server/{server.service,Containerfile,bundle.sh,frt-server.conf}` | R-01, R-02, R-08 |
| `sub:docs` | `docs/server.md`, `docs/server_privacy.md`, `specs/frt_server.md`, `plans/implementation_order.md`, `plans/server_o1_results.md` | R-01, R-05, R-06 |

## 3. Requirement compliance matrix

Source: section 9 of `plans/server_o1_plan.md` (phase E), its decisions D5 and D9, section E of `plans/server_o1_results.md`, and the message of the commit.

| Req ID | Requirement | Slice | Status | Findings | Evidence |
| --- | --- | --- | --- | --- | --- |
| R-01 | Point 1: a program, a service with `DynamicUser`, and a container, with one page | `sub:packaging` | Partial | F-001, F-013, F-016, F-017 | `server.service:17-19`, `Containerfile:1-15`, `docs/server.md:28-67`. The program alone does not start |
| R-02 | Point 2: one file with eight settings, and everything has a default | `sub:operation` | Partial | F-002, F-003, F-015 | `frt-server.conf`, and the test at `config.rs:479`. `contact` has no effect |
| R-03 | Point 3: stop, replace, start. Devices come back after random pauses of up to 30 s | `sub:operation` | Met | — | `crates/frt-box/src/lib.rs:37-42`. Real devices use it from phase C, and the results say so |
| R-04 | Point 4: monitoring on a local port. Numbers for each account only as a number | `sub:operation` | Partial | F-006, F-007, F-014 | `watch.rs:123-128`, `:141-249`, `:332-341` |
| R-05 | Point 5: no backup, and the page says why | `sub:docs` | Met | F-016 | `docs/server.md:150-156` |
| R-06 | Point 6: a page about what a server sees and keeps | `sub:docs` | Partial | F-005, F-010 | `docs/server_privacy.md:13-24` |
| R-07 | Exit check: an update while 100 devices are writing loses nothing | `sub:operation` | Met | F-007 | `tests/operation.rs:357`. It passes here too |
| R-08 | Exit check: from the download to the first change in less than 10 minutes | `sub:packaging` | Met | — | only the results say so, see section 7 |
| R-09 | A service prints no code, and `account new` waits for a server that is starting | `sub:operation` | Met | F-011, F-012 | `main.rs:346`, `admin.rs:318-326` |
| R-10 | Codes do not contain 0.0.0.0, and a wrong folder gives no code | `sub:operation` | Partial | F-004, F-008, F-009 | `config.rs:144-162`, `admin.rs:337-351` |

## 4. Canonical findings

### F-001 · High · The third way of installing does not work: the server cannot start with a relative folder

- **Severity / Confidence / Category / Slice / Req:** High / high / `bug` / `sub:operation` / R-01
- **Location:** `crates/frt-server/src/main.rs:306`, `docs/server.md:64`

**Issue.** The page names three ways. The third one is "Only the program", to try it out, with this command: `./frt-server run --data-dir ./data`. It always ends with an error:

`frt-server: open mailbox fdb: mailbox fdb error: I/O error: Operation not permitted (os error 1)`

1. The server creates the folder and its key, and then locks itself in.
2. After that, it opens the database in the folder `./data/mailbox`. For a relative folder, `fdb` asks for the current one with `getcwd`.
3. The sandbox does not allow this call, so the database cannot be opened.

Without any options it is the same, because the default folder is `frt-server-data`, which is relative, too. The message leads nobody to the cause. With an absolute folder, everything works.

**Evidence.** My runs at this commit, in three folders on two file systems: `--data-dir ./data` and a start without options end with exit code 1, and `--data-dir /var/tmp/…/data` works. `strace` shows that the only call with `EPERM` is `getcwd`. `run_server` uses `cfg.data_dir` as it was given (`main.rs:306-336`). All tests use absolute folders (`tests/operation.rs:25-31`), and the results describe only the service and the container.

**Fix.** Make the folder absolute in `run_server`, before the sandbox (`std::path::absolute`). Then the messages and `admin.sock` have the whole path as well.

**Test.** Start the program in an empty folder with exactly the command of the page, and once without options.

**At HEAD.** Still present. The same run with `7489f99` ends with the same error.

### F-002 · Medium · The setting `contact` has no effect

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `missing-req` / `sub:operation` / R-02
- **Location:** `crates/frt-server/src/lib.rs:131`, `crates/frt-server/frt-server.conf:18-19`

**Issue.** The fifth setting is "How to reach whoever runs this server". Whoever fills it in expects that the users can see it. But the service and the container never use it, and nobody ever sees it.

If somebody runs only the program, it is used, but wrongly: at the first start it becomes the contact of the first account, as if the operator was the customer.

**Evidence.** `cfg.contact` is used in only one place, `add_account` at the first start with a code (`lib.rs:131`). `server.service:12` and `Containerfile:15` start with `--no-setup-code`. My run: with `contact = ops@example.com` and `--no-setup-code`, the address is in no output and no account. Without that option, `account list` shows it as the contact of the first account.

**Fix.** Give it to the users: in the code, in `Welcome`, or at least in the output of `account new`. Do not save it as the contact of an account.

**Test.** Set `contact`, start with `--no-setup-code`, and expect it where users see it.

**At HEAD.** Still present.

### F-003 · Medium · With an IPv6 address as `name`, nobody can connect

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:operation` / R-02
- **Location:** `crates/frt-server/src/config.rs:151`, `crates/frt-server/src/node.rs:189-191`

**Issue.** `name` may be an address, also an IPv6 one. The code then contains it. But the server listens only at `0.0.0.0`, which is IPv4, and the file and the page name no setting for that. All devices get no answer. The page explains this error with a closed port, so the operator looks in the wrong place. A name that has only an IPv6 address in DNS has the same problem.

**Evidence.** My run at this commit: with `--name ::1`, the server says `LISTENING 0.0.0.0:45602`, and `check` with its code ends with "cannot reach the server. [::1]:45602: no answer within 10 s". `bind_endpoint` listens only at `bind_addr()` (`node.rs:189-191`), and `bind_ip` is `0.0.0.0` by default (`config.rs:121`). The test at `config.rs:504` even expects this code for a server at `0.0.0.0`.

**Fix.** Listen on both. Until then, refuse an IPv6 address as `name` if `bind_ip` is IPv4, and say so on the page.

**Test.** Start with `name = ::1` and everything else from the download. Either `check` passes, or the start fails with a clear message.

**At HEAD.** Still present.

### F-004 · Medium · A code can still contain 0.0.0.0 or an old address

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:operation` / R-10
- **Location:** `crates/frt-server/src/config.rs:156`, `crates/frt-server/src/lib.rs:118-122`

**Issue.** Without `name`, the server looks for its address only once, when it starts.

1. A computer at the office starts. The network comes later than the service, for example over Wi-Fi.
2. `address_in_network` finds nothing, and the address stays `0.0.0.0:4433` without a message.
3. Later the network is there. `account new` asks the server, gets the address from the start, and prints a code with `0.0.0.0`.

On the same computer, `check` even says that the server works, because there `0.0.0.0` leads to the computer itself. If the computer gets another address from the router later, new codes have the old one until the server is restarted.

**Evidence.** `start_prepared` puts the addresses into `public_code` once (`lib.rs:118-122`), and each `CODE` returns this. The test at `config.rs:510-513` leaves out the case without a network, with the comment "A computer without a network has no better one". I could not switch off the network here, so this was only followed in the code.

**Fix.** Look for the address at each `account new`. If there is none, create no account and say that `name` is missing.

**Test.** `addresses` with a replaced `address_in_network` that finds nothing first, and then an address.

**At HEAD.** Still present.

### F-005 · Medium · The page for users leaves out things that the server keeps

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `security` / `sub:docs` / R-06
- **Location:** `docs/server_privacy.md:15`

**Issue.** The page promises to list what a server sees and keeps. These things are missing:

- **Removed spaces.** The server keeps their hidden name, the account, and the number of the last list until the account is removed. A space gets a new name after each change of members, and all earlier names stay as well. So the server knows for a long time how many spaces an account had, and how often members changed. The page says "As long as the space uses the server".
- **When an account was created.** This is in the account, until it is removed. The page says that such times are kept "as long as connections".
- **Which device has collected which change.** This is saved with each change until it is deleted, and shows which devices were on since it arrived.

Also, "Who wrote a change" is listed as something that the server cannot see. From phase C on, each author has a stream of their own. So the server can see which changes come from the same author, just not their name.

**Evidence.** `retire_tag` empties the list of keys and saves the row again (`crates/frt-box/src/shelf.rs:1927-1956`). The columns are in `crates/frt-server/src/disk.rs:213` (`created_at_ms`), `:223-230` and `:246` (`done_by`). The results mention the removed spaces, the page does not.

**Fix.** Add the three lines. Delete the notes of removed spaces after some time, for example when the list number could no longer come from an old device.

**Test.** A test that compares the columns of the tables with a list, so that a new one is not forgotten on the page.

**At HEAD.** Still present.

### F-006 · Medium · If the disk is full, neither the log nor the numbers say so

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `bug` / `sub:operation` / R-04
- **Location:** `crates/frt-server/src/engine.rs:1144`

**Issue.** If a commit fails, each device gets an error, and that is all. The server prints nothing, and no number grows. `frt_server_refused_total` does not count it. The operator only sees that `frt_server_commits_total` stands still, and the page does not mention this number. All devices collect their changes meanwhile, and nobody knows why.

The same holds for the cleaning: if old connections with their addresses cannot be deleted, nobody hears of it, although the page for users promises 30 days.

**Evidence.** The `Err` branch reloads the data and answers the callers (`engine.rs:1144-1158`). `run_maintenance` has its result thrown away (`lib.rs:205`), and so have `record_event` and `maybe_checkpoint`. `eprintln!` is only in `main.rs`, for the usage, the sandbox and the last error.

**Fix.** A number `frt_server_failed_commits_total`, and a message in the log, at most once a minute. The same for the cleaning. Name both on the page.

**Test.** Let the commits fail, and expect the number, the message, and no `Ok`.

**At HEAD.** Still present.

### F-007 · Medium · Several promises could break without a failing test

- **Severity / Confidence / Category / Slice / Req:** Medium / high / `test-gap` / `sub:operation` / R-04, R-07
- **Location:** `crates/frt-server/tests/operation.rs:407`

**Issue.**

- **"Only on the computer itself":** all tests ask at 127.0.0.1. If `watch::bind` used 0.0.0.0, they would all pass.
- **"None was refused for coming too early":** the test expects `connection_rate` to be 0. No test ever sees this number above 0, so it would also pass if nobody counted.
- **Eight reasons:** only `refused` is checked from end to end.
- **The numbers of devices, pieces and bytes:** from end to end they are only seen as 0. If two were mixed up in `Monitor::numbers`, nothing would fail.
- **The service, the container and `bundle.sh`** are in no test. If somebody removed `--no-setup-code`, secrets would be in the log again, and all tests would pass.

**Evidence.** `tests/operation.rs:187-212`, `:228-230`, `:407`, and the unit tests in `watch.rs:343-425`, which use a snapshot made by hand.

**Fix.** One test for each line. For the files: read them, and expect `--no-setup-code` in `ExecStart` and `CMD`.

**At HEAD.** Still present. `f79b112` adds `connection_limit` to one check, also with 0.

### F-008 · Low · After a check from a computer whose clock is ahead, all others fail

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:operation` / R-10
- **Location:** `crates/frt-server/src/check.rs:88`

**Issue.** `check` always uses the same space of an account, and the time as the number of its list. The server remembers the last number, also of a removed space.

1. A laptop whose clock is an hour ahead runs `check`. It works.
2. For one hour, `check` from any other computer fails: "the server does not accept the account. Was it removed, or is another check running?"

The page explains this with a removed account or an old code. So the operator creates a new account, although nothing is wrong.

**Evidence.** My test at this commit: the space of the check is removed with a number from one hour ahead, and then `check` gives exactly this message. `register_without_replace` refuses each number that is not higher, also for a removed space (`crates/frt-box/src/shelf.rs:1525`).

**Fix.** Name the clock as a third cause in the message and on the page, or let the check try again with a second space.

**Test.** Remove the space of the check with a number from the future, and then run `check`.

**At HEAD.** Still present.

### F-009 · Low · An interrupted check leaves its space behind, and a check can push out a real change

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:operation` / R-10
- **Location:** `crates/frt-server/src/check.rs:119`

**Issue.** `check` registers a space, and removes it as its last step. If it is interrupted in between, the space stays, with two devices that do not exist, and perhaps with a change that nobody will ever collect. Then `frt_server_oldest_piece_age_seconds` rises towards 30 days, which the page calls a sign of a problem. The next complete check of the same account cleans up.

The change of the check also counts for the storage of the account. If that is full, the server deletes the oldest real change of the team to make room.

**Evidence.** The removal is a step of the same future (`check.rs:119-121`), which the limit of 30 seconds and Ctrl+C end. My tests at this commit: after an interruption behind "registered a space", the server has one space left. An account with a limit of 10,000 bytes has nine changes before the check and eight after it, and the check says that the server works.

**Fix.** Remove the space outside of the time limit, over a new connection if necessary, and say so if this fails. Use a piece of a few bytes.

**Test.** End the check after each step. Afterwards, the server must have no space, or the output must say that one stayed.

**At HEAD.** Still present.

### F-010 · Low · If only the program runs, other users of the computer can read the IP addresses

- **Severity / Confidence / Category / Slice / Req:** Low / high / `security` / `sub:operation` / R-06
- **Location:** `crates/frt-server/src/main.rs:306`

**Issue.** The service and the container keep everything in a folder that only the server can open. With the third way, `./frt-server run --data-dir ./data`, the folder gets the usual rights. Every user of this computer who can reach it can read who was connected, when, and from which address.

**Evidence.** My run with the usual umask of 022: `data` and `data/connlog` have the mode 755, and `connlog/conn-020819.log` has 644. Each line has the time, the address, the port and the key of the device. The key of the server and the files of `fdb` have 600.

**Fix.** Create the folder with the mode 0700, or set the umask to 077 at the start, as the service does.

**Test.** Start with the umask 022. Nobody else may read anything in the folder.

**At HEAD.** Still present.

### F-011 · Low · An account can be created without its code

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:operation` / R-09
- **Location:** `crates/frt-server/src/main.rs:401`

**Issue.** `account new` creates the account first and asks for the addresses after that. If the second step fails, for example because the server ends in between, an account stays whose secret nobody has. Trying again creates another one.

**Evidence.** `cli_add_account`, then `cli_public_code` with `?` (`main.rs:401-414`).

**Fix.** Ask for the addresses and make the code first, and create the account last.

**Test.** A server that closes the connection for `CODE`. `account list` must stay empty.

**At HEAD.** Still present.

### F-012 · Low · In a container, a command can open the database while the server starts

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `concurrency` / `sub:operation` / R-09
- **Location:** `crates/frt-server/src/admin.rs:318`

**Issue.** `wait_for_server` does not wait if the folder belongs to the user who calls. In a container, `docker exec` uses the same user as the server. So a command directly after the second start, before `admin.sock` is there, opens the database itself. Then either the command fails, or the server, which ends and is started again by Docker.

**Evidence.** `usable_offline` returns `Ok` for the same user, so the loop ends at once (`admin.rs:318-326`). `fdb` locks its folder. This was followed in the code, and not seen in a run.

**Fix.** Always try the socket for a moment if `server.key` exists.

**Test.** `account list` in a loop while a server with an existing folder starts.

**At HEAD.** Still present.

### F-013 · Low · An error that stays restarts the service forever, and nobody is told

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `integration` / `sub:packaging` / R-01
- **Location:** `crates/frt-server/server.service:13`

**Issue.** `Restart=on-failure` with `RestartSec=2` gives at most five starts in ten seconds, so the usual limit of systemd is hardly ever reached. With a wrong setting or a port that is in use, the service starts every two seconds without end. `systemctl enable --now` still reports success, and the page does not say that one should look.

The port for monitoring counts as such an error, too. If 9464, the example of the page, is used by another program, the whole mailbox does not start.

**Evidence.** `crate::watch::bind(port).await?` ends the start (`lib.rs:113-116`). The limits of systemd are from its documentation, not from a run.

**Fix.** `StartLimitIntervalSec=60`, and `systemctl status frt-server` as a step of the page. Run without monitoring if only its port is missing, and say so in the log.

**Test.** Start with a used port for monitoring.

**At HEAD.** Still present.

### F-014 · Low · A few idle connections block the numbers, and any web page can ask for them

- **Severity / Confidence / Category / Slice / Req:** Low / high / `perf` / `sub:operation` / R-04
- **Location:** `crates/frt-server/src/watch.rs:303`

**Issue.** Requests are answered one after the other, with five seconds for each. Three connections that say nothing hold up the next answer for 15 seconds, and Prometheus gives up after ten.

The `Host` of a request is not checked. A web page in a browser on the same computer could read the numbers if its name leads to 127.0.0.1. They contain amounts, and no keys.

**Evidence.** My test at this commit: the numbers come after 1 ms, and with three idle connections after 15.0 s. A request with `Host: evil.example` gets them, too. `serve` waits for each answer before it accepts the next connection (`watch.rs:303-317`).

**Fix.** Read several requests at the same time, and only collect the numbers one after the other. Accept only `localhost` and `127.0.0.1` as `Host`.

**Test.** Three idle connections and a normal one, which must be answered within two seconds.

**At HEAD.** Still present.

### F-015 · Low · Settings that cannot be right are accepted

- **Severity / Confidence / Category / Slice / Req:** Low / high / `bug` / `sub:operation` / R-02
- **Location:** `crates/frt-server/src/config.rs:234`

**Issue.**

- **`folder =`** (empty): the server writes `server.key`, `mailbox` and `connlog` into the folder where it was started, and then ends with an error.
- **`port = 0`:** the server starts with a random port, and with another one after each restart. All codes are wrong then.
- **The same setting twice:** the last one counts, without a message.
- **`conn_log_retention_days = 0`** deletes everything at once. The file does not say whether 0 means that or "forever".

**Evidence.** My runs of the program at this commit. `validate` checks none of this, and the test for the eight settings counts lines and not names (`config.rs:485-489`).

**Fix.** Refuse a repeated name, an empty folder and the port 0 in the file. Say in the file what 0 days means.

**Test.** One line for each of these cases.

**At HEAD.** Still present.

### F-016 · Low · Some steps and sentences of the page are missing or wrong

- **Severity / Confidence / Category / Slice / Req:** Low / high / `integration` / `sub:docs` / R-01, R-05
- **Location:** `docs/server.md:152`

**Issue.**

- "It is not the only place for anything" is wrong. If Ana brings a change, switches off, and loses her laptop, the server has the only copy until somebody collects it. Line 170 says it correctly.
- An update does not replace `frt-server.service`. Changes to it never arrive.
- The commands for accounts do not fit the third way, "Only the program", which has no file with settings. It needs `--data-dir ./data`.
- The download has no checksum and no signature.

**Evidence.** Lines 62-67, 86-96, 126-130 and 152 of `docs/server.md`.

**Fix.** Correct the sentence, and add the steps.

**At HEAD.** Still present.

### F-017 · Low · Small gaps in the container and in `bundle.sh`

- **Severity / Confidence / Category / Slice / Req:** Low / medium / `integration` / `sub:packaging` / R-01
- **Location:** `crates/frt-server/Containerfile:3`

**Issue.**

- Docker ends a container after ten seconds, the service has 30 "for a slow disk". The commands of the page do not change that.
- The image of Debian is named by its version only, so each build can have another one.
- `bundle.sh` with a relative folder writes into the repository, and not where it was called.
- On another processor than x86-64, `bundle.sh` builds a server without its sandbox, and the program does not say so (`main.rs:321-331`).

**Evidence.** `Containerfile:3`, `bundle.sh:5-7`, and `server.service:15-16`.

**Fix.** `--stop-timeout 30` in the command, the digest of the image, the folder made absolute before `cd`, and an error for other processors.

**At HEAD.** Still present.

## 5. Prioritized remediation plan

**Tier 1: must fix (Critical, High, missing requirements)**

- `sub:operation`: F-001 (The third way of installing does not work: the server cannot start with a relative folder), F-002 (The setting `contact` has no effect)

**Tier 2: optional and polish (Medium, Low)**

- `sub:operation`: F-003 (With an IPv6 address as `name`, nobody can connect), F-004 (A code can still contain 0.0.0.0 or an old address), F-006 (If the disk is full, neither the log nor the numbers say so), F-008 (After a check from a computer whose clock is ahead, all others fail), F-009 (An interrupted check leaves its space behind, and a check can push out a real change), F-011 (An account can be created without its code), F-012 (In a container, a command can open the database while the server starts), F-015 (Settings that cannot be right are accepted)
- `sub:docs`: F-005 (The page for users leaves out things that the server keeps), F-016 (Some steps and sentences of the page are missing or wrong)
- `dom:testing`: F-007 (Several promises could break without a failing test)
- `dom:security`: F-010 (If only the program runs, other users of the computer can read the IP addresses)
- `sub:packaging`: F-013 (An error that stays restarts the service forever, and nobody is told), F-017 (Small gaps in the container and in `bundle.sh`)
- `dom:concurrency-perf`: F-014 (A few idle connections block the numbers, and any web page can ask for them)

## 6. High-leverage tests to add

1. **A full disk (F-006):** a number, a message, and no `Ok`.
2. **The port for monitoring at the address of the network** must refuse (F-007).
3. **Each reason once (F-007),** and its number must be exactly one higher.
4. **`account new` without a network, and after the address has changed (F-004).**
5. **A check that ends after each of its steps (F-009),** and two checks with clocks that are an hour apart (F-008).

## 7. Validation results and unverified areas

The change was read by a reviewer of its own and by the orchestrator. Each finding was then traced in the code again. Those with a test were run in a copy of this commit outside of the repository. I graded four of them lower than the reviewer, because they need rare conditions and lose nothing.

| Check | Result |
| --- | --- |
| `cargo clippy` for `frt-server` and `frt-box`, and `cargo fmt --check`, at HEAD | clean |
| `frt-box`, and `frt-server --lib`, at HEAD | 20 and 14 pass, 2 ignored |
| `tests/operation.rs`, with the update while 100 devices are writing, at HEAD | 4 pass |
| `tests/crash_200_kills.rs` and `tests/server_protocol.rs`, at HEAD | 1 and 6 pass |
| The third way of the page, `run --data-dir ./data`, at this commit and at HEAD | fails (F-001) |
| My tests for F-002, F-003, F-008 to F-010, F-014 and F-015 | each shows what the finding says |

These parts were checked as well, and no mistake was found:

- No text from outside gets into the numbers. An account is a number that is made from its key, and at most 100 are listed.
- A change is confirmed only after it is saved, and bringing it again is harmless. So a lost answer during an update loses nothing.
- `admin.sock` exists before the key, only its owner can use it, and a second server in the same folder is refused.
- As `root` without a running server, `account` creates no files that the service could not open.
- `check` asks for the code, so that it does not have to be in the list of processes.

**Not verified:**

- The installation on an empty Debian with `systemd`, and the one in a container. I did not repeat them. The results describe them, and the commands of the page agree with the files.
- Whether the server ends within ten seconds under load. The end of `iroh` was not looked at.
- `podman`. If it hides the address of the sender, all devices would share the limits of one address, and the log would have wrong addresses. The results also call this unchecked.
- Whether deleted rows really leave the files of `fdb`. This matters for the promise of 30 days.
