#!/usr/bin/env python3
"""Two devices that share a space, each in a pod of its own with systemd, in one local network. The
cluster runs with `kind` on this computer.

    tests/kind/run.py up         create the cluster and both pods (needs sudo, docker, podman, kind)
    tests/kind/run.py test       everything that has to work, in about two minutes
    tests/kind/run.py measure    the times of phase I (plans/sync_y3_plan.md)
    tests/kind/run.py rest       wakeups on battery with nothing to do, takes 30 minutes
    tests/kind/run.py down       delete the cluster and what `up` has made

Build first, in release for `measure`:

    cargo build --locked --release -p frt-launch -p frt-escape -p frt-net -p frt-broker --bins
    cargo test --locked --release -p frt-broker --test device --no-run

Both pods share the kernel of this computer. So sleep is only imitated by freezing a pod, and one
clock counts for both.
"""
import json, os, queue, re, subprocess, sys, threading, time
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
FOLDER = Path(os.environ.get("FRT_KIND") or Path.home() / ".cache/frt-kind").resolve()
TARGET = Path(os.environ.get("CARGO_TARGET_DIR") or REPO / "target").resolve() / "release"
NAME, NODE = "frt", "frt-control-plane"
CONFIG = FOLDER / "kubeconfig"
PROGRAMS = ["frt-launch", "frt-escape", "frt-net", "frt-store-host", "frt-b1-app", "frt-hostile-sync"]
# The session of the normal user in a pod. Not the one of root, as on a real computer.
USER = ("setpriv --reuid 1000 --regid 1000 --init-groups env -i HOME=/home/frt USER=frt PATH=/usr/bin:/bin "
        "XDG_RUNTIME_DIR=/run/user/1000 DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus").split()


def call(*args, time_limit=60, **more):
    done = subprocess.run([str(a) for a in args], capture_output=True, text=True, timeout=time_limit, **more)
    if done.returncode:
        raise SystemExit(f"{' '.join(map(str, args))[:200]}: {done.stdout[-600:]}{done.stderr[-600:]}")
    return done.stdout.strip()


def kubectl(*args, **more):
    return call("kubectl", "--kubeconfig", CONFIG, *args, **more)


def in_pod(pod, *args, **more):
    return kubectl("exec", pod, "--", *args, **more)


def in_node(text, **more):
    return call("docker", "exec", NODE, "sh", "-c", text, **more)


def device_program():
    found = [p for p in TARGET.glob("build/frt-broker/*/out/device-*") if p.suffix == "" and os.access(p, os.X_OK)]
    found += [p for p in TARGET.glob("deps/device-*") if p.suffix == "" and os.access(p, os.X_OK)]
    if not found:
        raise SystemExit("build first, see --help")
    return max(found, key=lambda p: p.stat().st_mtime)


class Failed(Exception):
    pass


def short(failed):
    """Without the many rows that a failed app has printed."""
    return re.sub(r"\[\[UInt64.*?(\]\]|$)", "[...]", str(failed))


class Device:
    """A broker in a pod. Every method that sends a command waits for the answer."""

    def __init__(self, pod, folder):
        self.pod, self.folder, self.count = pod, folder, 0
        self.answers, self.log = {}, []
        self.lock = threading.Lock()
        self.start()

    def start(self):
        self.p = subprocess.Popen(
            ["kubectl", "--kubeconfig", CONFIG, "exec", "-i", self.pod, "--", *USER, str(device_program()),
             "--exact", "device", "--ignored", "--nocapture"],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, bufsize=1)
        self.answers = {"": queue.Queue()}
        threading.Thread(target=self.read, args=(self.p,), daemon=True).start()
        self.send(self.folder)
        self.take("", 30)

    def send(self, line):
        self.p.stdin.write(line + "\n")
        self.p.stdin.flush()

    def read(self, p):
        for line in p.stdout:
            line = line.rstrip("\n")
            found = re.match(r"([=!])(\w*) (.*)", line)
            if found and found[2] in self.answers:
                self.answers[found[2]].put((found[1], found[3]))
            else:
                self.log.append(line)
        for answers in list(self.answers.values()):
            answers.put(("!", "the device has ended"))

    def take(self, tag, limit):
        try:
            sign, text = self.answers[tag].get(timeout=limit)
        except queue.Empty:
            raise Failed(f"{self.pod}: no answer in {limit} s") from None
        if sign == "!":
            raise Failed(f"{self.pod}: {text}\n" + "\n".join(self.log[-15:]))
        return text

    def begin(self, line):
        """Run a command next to others. The result is a function that waits for its answer."""
        with self.lock:
            self.count += 1
            tag = f"t{self.count}"
            self.answers[tag] = queue.Queue()
            self.send(f"@{tag} {line}")
        return lambda limit=90: self.take(tag, limit)

    def __call__(self, line, limit=90):
        return self.begin(line)(limit)

    def app(self, script):
        """Start the test app. The result is a function that waits for its output."""
        launch = self(f"app {script}")
        return lambda secs=60: self(f"wait {launch} {secs}", secs + 10)

    def rows(self, count):
        self.app(f"open tasks;rows 0 {count} 7")(20)

    def end(self):
        self.send("end")
        try:
            self.p.wait(30)
        except subprocess.TimeoutExpired:
            self.p.kill()
            raise Failed(f"{self.pod}: does not end") from None

    def crash(self):
        """Kill the broker itself. Everything it has started has to end too."""
        in_pod(self.pod, "pkill", "-9", "-x", device_program().name[:15])
        self.p.wait(20)


def freeze(pod, frozen):
    """Nothing in the pod runs anymore, as if the computer slept."""
    group = in_node(f"g=$(cut -d: -f3 /proc/{pid(pod)}/cgroup); g=/sys/fs/cgroup${{g%/init.scope}}; "
                    f"echo {int(frozen)} > $g/cgroup.freeze; echo $g")
    end = time.time() + 10
    while f"frozen {int(frozen)}" not in in_node(f"cat {group}/cgroup.events"):
        if time.time() > end:
            raise Failed(f"{pod} cannot be frozen")


def pid(pod):
    text = in_node(f"crictl inspect $(crictl ps -q --label io.kubernetes.pod.name={pod})")
    return json.loads(text)["info"]["pid"]


def address(pod):
    return re.search(r"inet ([\d.]+)/", in_pod(pod, "ip", "-4", "addr", "show", "eth0"))[1]


def move(pod, new):
    """The computer gets another address, as in another network. Returns when that was: only starting the
    command can take longer than everything that comes after it."""
    old = address(pod)
    route = in_pod(pod, "ip", "route", "show", "default")
    when = in_pod(pod, "sh", "-ec", f"cut -d' ' -f1 /proc/uptime; ip addr del {old}/24 dev eth0; "
                  f"ip addr add {new}/24 brd + dev eth0" + (f"; ip route replace {route}" if route else ""))
    asleep = time.clock_gettime_ns(time.CLOCK_BOOTTIME) - time.clock_gettime_ns(time.CLOCK_MONOTONIC)
    return int(float(when) * 1e9) - asleep


def ids(d):
    """How many rows a device has, and a hash of their numbers."""
    return d.app("open tasks;ids 0 7")(20)


def equal(a, b, count, limit=60):
    """Both get the same rows, and every own change its final place. Returns how long that took."""
    begin = time.time()
    while True:
        found = [ids(d) for d in (a, b)]
        own = [d("own").split() for d in (a, b)]
        if found[0] == found[1] and int(found[0].split()[0]) == count and all(x == y for x, y in own):
            return f"equal after {time.time() - begin:.1f} s"
        if time.time() > begin + limit:
            raise Failed(f"not equal after {limit} s, with {count} rows: {found}, own changes {own}")
        time.sleep(0.2)


def edit(a, b, first, count=20):
    """Both write at the same time."""
    apps = [d.app(f"save tasks tasks 7 {first + n * 1000} {count}") for n, d in enumerate((a, b))]
    for wait in apps:
        wait(30)


def share(a, b):
    a("create")
    a.app("fill tasks tasks 7 0 50")()
    text = a("invite")
    members, rows = b(f"look {text}").split()
    assert (members, rows) == ("1", "50"), (members, rows)
    took = b(f"join {text}")
    b.rows(50)
    for d in (a, b):
        d("connect 1 20")
    return float(took)


STEPS = []


def step(what):
    now = time.time()
    STEPS.append(now)
    print(f"  {what}", flush=True)


def scenario(a, b, name, announced):
    """Everything that has to work. `announced`: they find each other by themselves."""
    step(f"[{name}] joined in {share(a, b):.0f} ms")
    count = 50
    edit(a, b, 1_000)
    count += 40
    took = equal(a, b, count)
    step(f"[{name}] both have written at the same time, {took}")

    freeze(b.pod, True)
    a.app("save tasks tasks 7 5000 20")()
    # A path ends after 15 s without a sign of life.
    end = time.time() + 40
    while a("connected") != "0":
        if time.time() > end:
            raise Failed("the sleeping device still counts as connected")
        time.sleep(0.5)
    freeze(b.pod, False)
    count += 20
    took = b("connect 1 30")
    same = equal(a, b, count)
    step(f"[{name}] after sleeping: found again in {float(took):.0f} ms, {same}")

    if announced:
        # The side that has moved, and then the one that was moved away from.
        for n, d in enumerate((b, a)):
            old, new = address(d.pod), f"10.244.0.{200 + n + 10 * (name != 'alone')}"
            move(d.pod, new)
            edit(a, b, 10_000 * (n + 1))
            count += 40
            took = equal(a, b, count)
            step(f"[{name}] {d.pod} has moved from {old} to {new}, {took}")

    first = 100_000
    for d in (a, b):
        for what in ("service", "store"):
            apps = [e.app(f"save tasks tasks 7 {first + n * 1000} 300") for n, e in enumerate((a, b))]
            time.sleep(0.4)
            d(f"kill {what}")
            for wait in apps:
                wait(40)
            first, count = first + 10_000, count + 600
            took = equal(a, b, count)
            step(f"[{name}] the {what} of {d.pod} was killed while both wrote, {took}")
        launch = d(f"app save tasks tasks 7 {first} 100000")
        time.sleep(0.4)
        d(f"kill {launch}")
        time.sleep(0.2)
        d.crash()
        d.start()
        # How much the app had saved is not known, but both have to agree on it.
        first += 200_000
        d("connect 1 40")
        mark = d.app(f"save tasks tasks 7 {first} 1")
        mark()
        first += 10_000
        count = agree(a, b)
        step(f"[{name}] an app and the broker of {d.pod} were killed, and both have {count} rows")
    for d in (a, b):
        if (refused := d("refused")) != "0":
            raise Failed(f"{d.pod}: the service tried something forbidden {refused} times")
    b("leave")
    b("gone 30")
    end = time.time() + 20
    while a("members") != "1":
        if time.time() > end:
            raise Failed("the device that has left is still a member")
        time.sleep(0.1)
    step(f"[{name}] {b.pod} has left")


def agree(a, b):
    """Both have the same rows, and it stays like that."""
    end, same = time.time() + 40, 0
    while same < 3:
        if time.time() > end:
            raise Failed(f"they do not agree: {found}")
        found = [ids(d) for d in (a, b)]
        same = same + 1 if found[0] == found[1] else 0
        time.sleep(0.3)
    return int(found[0].split()[0])


# The cluster.

NODE_IMAGE = "docker.io/kindest/node@sha256:a1ed56cfb0e7b93589bdf97c8cd566405a265939e3620fc4f5de89adff580ae5"
CNI = "https://github.com/containernetworking/plugins/releases/download/v1.9.0/cni-plugins-linux-amd64-v1.9.0.tgz"
CNI_SHA256 = "58c03705426e929658f45a851df15a86d06ef680cacbf3f2dc127731ca265c28"
# The kind of network that `kind` brings connects pods only through a router, and announcements do not
# pass that. With a bridge, both are in one local network.
NETWORK = {"cniVersion": "1.0.0", "name": "frt", "plugins": [
    {"type": "bridge", "bridge": "frt0", "isGateway": True, "ipMasq": True, "ipam": {
        "type": "host-local", "routes": [{"dst": "0.0.0.0/0"}],
        "ranges": [[{"subnet": "10.244.0.0/24", "rangeEnd": "10.244.0.199"}]]}}]}
# The node and its kubelet write these into the kernel of this computer. They are put back afterwards.
KERNEL = ["kernel.core_pattern", "kernel.kptr_restrict", "kernel.panic", "kernel.panic_on_oops", "kernel.pid_max",
          "kernel.printk", "kernel.sysrq", "kernel.yama.ptrace_scope", "vm.max_map_count", "vm.mmap_min_addr",
          "vm.overcommit_memory", "vm.panic_on_oom", "kernel.keys.root_maxkeys", "kernel.keys.root_maxbytes",
          "fs.inotify.max_user_instances", "fs.inotify.max_user_watches"]


def pods(names):
    volumes = {"run": "/run", "tmp": "/tmp", "vartmp": "/var/tmp"}
    where = [{"name": n, "mountPath": p} for n, p in volumes.items()]
    where.append({"name": "target", "mountPath": str(TARGET.parent), "readOnly": True})
    spec = {
        "automountServiceAccountToken": False, "enableServiceLinks": False, "terminationGracePeriodSeconds": 3,
        "containers": [{
            "name": "device", "image": "localhost/frt-device:v1", "imagePullPolicy": "Never",
            "env": [{"name": "container", "value": "containerd"}],
            # systemd and the sandboxes need their own cgroups and mounts.
            "securityContext": {"privileged": True}, "volumeMounts": where}],
        "volumes": [{"name": "run", "emptyDir": {"medium": "Memory"}}, {"name": "tmp", "emptyDir": {"medium": "Memory"}},
                    {"name": "vartmp", "emptyDir": {}}, {"name": "target", "hostPath": {"path": "/frt/target"}}]}
    items = [{"apiVersion": "v1", "kind": "Pod", "metadata": {"name": n}, "spec": spec} for n in names]
    return json.dumps({"apiVersion": "v1", "kind": "List", "items": items})


def fresh_pods(*names):
    names = names or ("ana", "bob")
    kubectl("delete", "pod", "--all", "--wait=true", "--ignore-not-found")
    kubectl("apply", "-f", "-", input=pods(names))
    kubectl("wait", "--for=condition=Ready", *[f"pod/{name}" for name in names], "--timeout=50s")
    for name in names:
        in_pod(name, "sh", "-c", "chmod 1777 /tmp /var/tmp; for i in $(seq 100); do "
               "[ -S /run/user/1000/bus ] && exit 0; sleep 0.1; done; exit 1")


def up():
    FOLDER.mkdir(parents=True, exist_ok=True)
    proxy = ",".join(n for n in os.environ if n.lower() in ("http_proxy", "https_proxy", "no_proxy"))
    podman = ["sudo", *([f"--preserve-env={proxy}"] if proxy else []), "podman"]
    # podman uses the proxy of the user, which the service of docker does not know.
    def node():
        call(*podman, "pull", "-q", NODE_IMAGE, time_limit=600)
        call(*podman, "tag", NODE_IMAGE, "localhost/frt-kind-node:v1")
        call("bash", "-c", "set -o pipefail; sudo podman save localhost/frt-kind-node:v1 | docker load", time_limit=200)
    def device():
        call(*podman, "build", "-q", "--network", "host", "-t", "localhost/frt-device:v1", HERE, time_limit=900)
    def bridge():
        file = FOLDER / "cni.tgz"
        call("curl", "-sfL", "-m", "90", "-o", file, CNI, time_limit=100)
        import hashlib
        if hashlib.sha256(file.read_bytes()).hexdigest() != CNI_SHA256:
            raise SystemExit("the network plugin has another checksum")
        call("tar", "-xzf", file, "-C", FOLDER, "./bridge")
    together(node, device, bridge)
    config = {"kind": "Cluster", "apiVersion": "kind.x-k8s.io/v1alpha4", "networking": {"disableDefaultCNI": True},
              "nodes": [{"role": "control-plane", "extraMounts": [
                  {"hostPath": str(TARGET.parent), "containerPath": "/frt/target", "readOnly": True}]}]}
    before = [call("sudo", "sysctl", "-n", key) for key in KERNEL]
    try:
        call("kind", "create", "cluster", "--name", NAME, "--image", "localhost/frt-kind-node:v1", "--config", "-",
             "--kubeconfig", CONFIG, input=json.dumps(config), time_limit=240)
        call("docker", "cp", FOLDER / "bridge", f"{NODE}:/opt/cni/bin/bridge")
        call("docker", "exec", "-i", NODE, "sh", "-c", "cat > /etc/cni/net.d/10-frt.conflist", input=json.dumps(NETWORK))
        call("bash", "-c", "set -o pipefail; sudo podman save localhost/frt-device:v1 | "
             f"docker exec -i {NODE} ctr -n k8s.io images import -", time_limit=120)
        kubectl("wait", "--for=condition=Ready", "node", "--all", "--timeout=50s")
    finally:
        for key, value in zip(KERNEL, before):
            if call("sudo", "sysctl", "-n", key) != value:
                print(f"put back: {key} = {value}")
                call("sudo", "sysctl", "-q", "-w", f"{key}={value}")
    kubectl("wait", "--for=create", "serviceaccount/default", "--timeout=50s")
    # The images are not on the disk yet. Until then, a new store starts too slowly for an installation.
    call("sync", time_limit=600)
    print("ready")


def down():
    call("kind", "delete", "cluster", "--name", NAME, "--kubeconfig", CONFIG, time_limit=120)
    call("bash", "-c", "docker rmi -f localhost/frt-kind-node:v1; sudo podman rmi -f localhost/frt-kind-node:v1 localhost/frt-device:v1")
    for name in ("kubeconfig", "cni.tgz", "bridge"):
        (FOLDER / name).unlink(missing_ok=True)


def together(*tasks):
    """Run them at the same time, and raise the first mistake after all have ended."""
    from concurrent.futures import ThreadPoolExecutor
    with ThreadPoolExecutor() as pool:
        for done in [pool.submit(task) for task in tasks]:
            done.result()


def pair(name, pods=("ana", "bob")):
    return [Device(pod, f"/var/tmp/{name}") for pod in pods]


def test():
    """Three pairs at the same time: without a way out of their network, with one, and through known
    addresses without announcements."""
    begin = time.time()
    names = ("alone", "route", "known")
    fresh_pods(*[f"{who}-{name}" for name in names for who in ("ana", "bob")])

    def run(name):
        pods = [f"{who}-{name}" for who in ("ana", "bob")]
        if name == "alone":
            for pod in pods:
                in_pod(pod, "ip", "route", "del", "default")
        a, b = pair(name, pods)
        if name == "known":
            for d in (a, b):
                d(f"port {d.folder} 47000")
                d(f"network silent {address(d.pod)}:47000")
        scenario(a, b, name, name != "known")
        a.end(), b.end()

    def report(name):
        try:
            run(name)
        except Failed as failed:
            # At once, while the others go on.
            print(f"  [{name}] FAILED: {short(failed)}", flush=True)
            raise Failed(name) from None

    together(*[lambda name=name: report(name) for name in names])
    print(f"passed in {time.time() - begin:.0f} s")


# The measurements.

LIMITS = []


def result(what, value, unit, limit=None, above=True):
    """`limit`: the design has to change if the value is above it (or below it)."""
    bad = limit is not None and (value > limit if above else value < limit)
    LIMITS.append((what, value, unit, limit, bad))
    rule = "" if limit is None else f"  (limit {limit:g} {unit}) {'TOO ' + ('MUCH' if above else 'LITTLE') if bad else 'ok'}"
    print(f"  {what}: {value:,.1f} {unit}{rule}", flush=True)


def part(values, percent):
    values = sorted(values)
    return values[min(len(values) - 1, len(values) * percent // 100)]


def lines(text, word):
    """The numbers after a word in the output of the test app."""
    return [[int(n) for n in line.split()[1:]] for line in text.split(";") if line.startswith(word + " ")]


def travel(what, writer, reader, first, count, pause, limit=None):
    """How long a change takes until the app on the other device sees it, and until it is confirmed."""
    watching = reader.app(f"watch tasks 0 7 {count}")
    time.sleep(1.5)
    confirming = writer.begin(f"confirm {count} 60")
    time.sleep(0.2)
    writing = writer.app(f"paced tasks tasks 7 {first} {count} {pause}")
    sent = {n: (start, end) for n, start, end in lines(writing(60), "sent")}
    seen = dict(lines(watching(60), "seen"))
    own = [(end - start) / 1e6 for start, end in sent.values()]
    ways = [(seen[n] - sent[n][0]) / 1e6 for n in sent]
    result(f"{what}: saved here, median", part(own, 50), "ms")
    result(f"{what}: seen on the other device, median", part(ways, 50), "ms")
    result(f"{what}: seen on the other device, p95", part(ways, 95), "ms", limit)
    result(f"{what}: seen on the other device, longest", max(ways), "ms")
    times = [int(t) for t in confirming(70).split()]
    # They are confirmed in the order in which they were made.
    waits = [(at - sent[n][0]) / 1e6 for n, at in zip(sorted(sent), times)]
    return waits


def link(pod, *rule):
    """Delay and loss for everything that this pod sends."""
    if rule:
        in_pod(pod, "tc", "qdisc", "replace", "dev", "eth0", "root", "netem", *rule)
    else:
        in_pod(pod, "tc", "qdisc", "del", "dev", "eth0", "root")


def measure_travel():
    """Each change alone, then a change that has to start a store, then a slow network."""
    a, b = pair("travel")
    result("joining with 50 rows", share(a, b), "ms")
    result("size of an invitation", len(a("invite")), "characters")
    for d in (a, b):
        d("power mains visible")
    # The first one is the home, so its own changes are confirmed at once.
    travel("from the home", a, b, 1_000, 200, 50, 100)
    waits = travel("to the home", b, a, 2_000, 200, 50, 100)
    result("confirmed by the home, median", part(waits, 50), "ms")
    result("confirmed by the home, p95", part(waits, 95), "ms", 200)
    for pod in ("ana", "bob"):
        # 100 ms there and back, and one in a hundred packets lost on each way.
        link(pod, "delay", "50ms", "loss", "1%")
    try:
        d_waits = travel("100 ms and 2% loss, to the home", b, a, 3_000, 100, 100)
        result("100 ms and 2% loss: confirmed, p95", part(d_waits, 95), "ms")
    finally:
        for pod in ("ana", "bob"):
            link(pod)
    a.end(), b.end()


def monotonic():
    """The clock that the test app prints. All pods share it with this computer."""
    return time.clock_gettime_ns(time.CLOCK_MONOTONIC)


def measure_waking():
    """How long after waking up a device has a change that somebody made meanwhile.

    The service cannot notice that a pod was frozen, because it recognizes sleep by a clock of the
    kernel that goes on only then. So this is the harder case: it only sees that others are silent."""
    # Below and above the 14 s after which the other side gives up the connection.
    sleeps = (4, 12, 18, 30)
    fresh_pods(*[f"{who}-{secs}" for secs in sleeps for who in ("ana", "bob")])

    def run(secs):
        pods = [f"{who}-{secs}" for who in ("ana", "bob")]
        # Several pairs in the same two pods. Each sleeps only once.
        pairs = [pair(f"waking{n}", pods) for n in range(6)]
        together(*[lambda p=p: share(*p) for p in pairs])
        watching = [b.app("watch tasks 0 7 1") for _, b in pairs]
        # The end of a connection that was shorter than a minute counts as one more failure, and the
        # pause before the next attempt doubles.
        time.sleep(65)
        freeze(pods[1], True)
        for a, _ in pairs:
            a.app("save tasks tasks 7 1000 1")()
        time.sleep(secs)
        begin = monotonic()
        freeze(pods[1], False)
        took = sorted((lines(wait(60), "seen")[0][1] - begin) / 1e6 for wait in watching)
        together(*[d.end for p in pairs for d in p])
        print(f"  slept {secs} s: {', '.join(f'{t:.0f}' for t in took)} ms", flush=True)
        result(f"has the changes after {secs} s of sleep, longest of {len(took)}", took[-1], "ms", 5_000)

    together(*[lambda secs=secs: run(secs) for secs in sleeps])


def measure_moving():
    """How long after getting another address a device has a change that somebody made meanwhile."""
    a, b = pair("moving")
    share(a, b)
    took = {a: [], b: []}
    for turn in range(8):
        mover = (a, b)[turn % 2]
        watching = b.app("watch tasks 0 7 1")
        time.sleep(1)
        begin = move(mover.pod, f"10.244.0.{220 + turn}")
        a.app(f"save tasks tasks 7 {1_000 + turn} 1")()
        took[mover].append((lines(watching(60), "seen")[0][1] - begin) / 1e6)
        b("connect 1 60")
        time.sleep(2)
    for d, times in took.items():
        print(f"  {d.pod} moves: {', '.join(f'{t:.0f}' for t in times)} ms", flush=True)
        result(f"has the changes after {d.pod} got another address, longest", max(times), "ms")
    a.end(), b.end()


def measure_starting():
    """A change for a device whose store sleeps. The home has to start it before it can confirm."""
    pairs = [pair(f"starting{n}") for n in range(5)]
    together(*[lambda p=p: share(*p) for p in pairs])
    # A store ends after two minutes without use.
    together(*[lambda d=d: d("rest 200", 210) for p in pairs for d in p])
    took = []
    for a, b in pairs:
        b.app("open tasks;rows 0 50 7")(20)
        confirming = b.begin("confirm 1 30")
        time.sleep(0.5)
        [(_, sent, _)] = lines(b.app("paced tasks tasks 7 1000 1 1")(20), "sent")
        took.append((int(confirming(40)) - sent) / 1e6)
        # Otherwise it was awake already.
    print(f"  {', '.join(f'{t:.0f}' for t in took)} ms", flush=True)
    result("confirmed by a home whose store has to start, longest", max(took), "ms")
    together(*[d.end for p in pairs for d in p])


def catch_up(name, disturbed):
    """10,000 changes while the other one is away. Then it gets them, and an app follows."""
    a, b = pair(name)
    share(a, b)
    b.end()
    # Several apps, because each waits for the disk after every change.
    apps = [a.app(f"save tasks tasks 7 {100_000 * (n + 1)} 2500") for n in range(4)]
    for wait in apps:
        wait(150)
    b = Device(b.pod, b.folder)
    b("power mains visible")
    count = 10_000 + 300 * disturbed
    watching = b.app(f"watch tasks 0 7 {count}")
    pacing = b.app("paced tasks tasks 7 900000 300 10") if disturbed else None
    seen = lines(watching(90), "seen")
    rate = count / ((seen[-1][1] - seen[0][1]) / 1e9)
    took = [(end - start) / 1e6 for _, start, end in lines(pacing(60), "sent")] if disturbed else []
    equal(a, b, 50 + count)
    a.end(), b.end()
    return rate, took


def measure_catching_up():
    rates = [catch_up(f"behind{n}", False)[0] for n in range(3)]
    print(f"  {', '.join(f'{rate:.0f}' for rate in rates)} per second", flush=True)
    result("catching up, the slowest of three", min(rates), "changes per second", 3_000, above=False)
    rate, batches = catch_up("disturbed", True)
    result("catching up while an app writes every 10 ms", rate, "changes per second")
    result("batch of an app while catching up, median", part(batches, 50), "ms")
    result("batch of an app while catching up, p99", part(batches, 99), "ms", 150)


def measure_joining():
    a, b = pair("many")
    a("create")
    a.app("fill tasks tasks 7 0 100000")(120)
    result("joining with 100,000 rows", float(b(f"join {a('invite')}", 100)), "ms", 6_000)
    b.rows(100_000)
    a.end(), b.end()


def measure_partners():
    """One device with 32 partners. They are all in the other pod, each with its own broker."""
    a = Device("ana", "/var/tmp/host")
    a("create")
    a.app("fill tasks tasks 7 0 1000")()
    others = []
    def start(n):
        others.append(Device("bob", f"/var/tmp/partner{n}"))
    for n in range(0, 32, 8):
        together(*[lambda n=n: start(n) for n in range(n, n + 8)])
        # The invitations one after the other, and the joins at the same time.
        texts = [a("invite") for _ in range(8)]
        # A device answers only ten strangers per minute, so this takes a few minutes.
        together(*[lambda d=d, t=t: d(f"join {t} 400", 410) for d, t in zip(others[-8:], texts)])
    a("connect 32 60")
    # Everybody writes at once, so that the service has something to do.
    apps = [d.app(f"save tasks tasks 7 {10_000 * (n + 1)} 20") for n, d in enumerate([a, *others])]
    for wait in apps:
        wait(60)
    a.app(f"open tasks;rows 0 {1_000 + 33 * 20} 7")(60)
    most, now = (int(n) / 1024 for n in a("memory service").split())
    result("memory of the service with 32 partners, most", most, "MB", 128)
    result("memory of the service with 32 partners, now", now, "MB")
    together(*[d.end for d in [a, *others]])


def rest():
    """Wakeups with nothing to do, on battery. Ten minutes alone, and ten next to strangers."""
    fresh_pods()
    a, b = pair("rest")
    share(a, b)
    for d in (a, b):
        d("rest 180", 190)
    def wakeups(what, secs, limit=None):
        before = [int(d("wakeups service")) for d in (a, b)]
        time.sleep(secs)
        for d, old in zip((a, b), before):
            result(f"{what}: {d.pod}", (int(d("wakeups service")) - old) / secs * 60, "wakeups per minute", limit)
    wakeups("connected", 30)
    for d in (a, b):
        d("power battery hidden")
    wakeups("on battery", 600, 30)
    # Two others in the same network that are not on battery. Everybody hears their announcements.
    c, e = pair("strangers")
    share(c, e)
    for d in (c, e):
        d("rest 180", 190)
    wakeups("on battery, next to two strangers", 600, 30)
    together(*[d.end for d in (a, b, c, e)])


def measure():
    for part_of_it in (measure_travel, measure_joining, measure_catching_up, measure_starting, measure_partners, measure_moving,
                       measure_waking):
        print(part_of_it.__name__.replace("_", " "), flush=True)
        # Nothing of the one before runs anymore.
        fresh_pods()
        part_of_it()
    bad = [what for what, *_, bad in LIMITS if bad]
    print(f"over a limit: {', '.join(bad)}" if bad else "all within the limits")


if __name__ == "__main__":
    commands = {"up": up, "down": down, "test": test, "measure": measure, "rest": rest}
    if len(sys.argv) != 2 or sys.argv[1] not in commands:
        raise SystemExit(__doc__)
    try:
        commands[sys.argv[1]]()
    except Failed as failed:
        raise SystemExit(f"FAILED: {short(failed)}")
