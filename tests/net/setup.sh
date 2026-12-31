#!/bin/bash
# Two devices, a switch and a router. In network namespaces of their own, so nothing reaches the real
# network. All cases run next to each other and take about 80 seconds.
#
#   cargo build --release -p frt-net --example node
#   sudo tests/net/setup.sh
#
# Each case has three namespaces: the devices "a" and "b", and "net" between them. "net" has a switch
# (10.78.1.0/24) with both devices, and a router from there to a second network (10.78.2.0/24), where
# "b" has another cable that is not plugged in. The last cases have a router of its own for each
# device instead, as at home, and "net" is the internet.
#
# `node.sh` has more cases without a router.
set -u
cd "$(dirname "$0")/../.."
target=${CARGO_TARGET_DIR:-target}
case $target in /*) ;; *) target=$PWD/$target ;; esac
program=$target/release/examples/node
[ -x "$program" ] || { echo "build it first: cargo build --release -p frt-net --example node"; exit 2; }
[ "$(id -u)" = 0 ] || { echo "needs root for the network namespaces"; exit 2; }

prefix=frt-setup-$$
out=$(mktemp -d)
spaces=()
cleanup() {
  for space in "${spaces[@]}"; do
    ip netns pids "$space" 2>/dev/null | xargs -r kill -9 2>/dev/null
    ip netns del "$space" 2>/dev/null
  done
  rm -rf "$out"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

net() { local part=$1; shift; ip -n "$prefix-$part" "$@"; }
inside() { local part=$1; shift; ip netns exec "$prefix-$part" "$@"; }

# new_space <case> <part>...
new_space() {
  local case=$1 part; shift
  for part in "$@"; do
    spaces+=("$prefix-$case-$part")
    ip netns add "$prefix-$case-$part" || exit 2
    net "$case-$part" link set lo up
  done
}
# cable <part> <its end> <other part> <its end>
cable() { net "$1" link add "$2" type veth peer name "$4" netns "$prefix-$3"; }
routes() { inside "$1" sysctl -qw net.ipv4.ip_forward=1; }

new_case() {
  local case=$1
  new_space "$case" a b net
  routes "$case-net"
  net "$case-net" link add switch type bridge
  net "$case-net" addr add 10.78.1.254/24 dev switch
  net "$case-net" link set switch up
  cable "$case-net" a1 "$case-a" eth1
  cable "$case-net" b1 "$case-b" eth1
  cable "$case-net" b2 "$case-b" eth2
  net "$case-net" link set a1 master switch up
  net "$case-net" link set b1 master switch up
  net "$case-net" addr add 10.78.2.254/24 dev b2
  net "$case-net" link set b2 up
  net "$case-a" addr add 10.78.1.1/24 dev eth1
  net "$case-b" addr add 10.78.1.2/24 dev eth1
  net "$case-b" addr add 10.78.2.2/24 dev eth2
  net "$case-a" link set eth1 up
  net "$case-a" route add default via 10.78.1.254
}
# plug <case> <1 or 2>: where the cable of "b" is.
plug() {
  net "$1-b" link set "eth$((3 - $2))" down
  net "$1-b" link set "eth$2" up
  net "$1-b" route replace default via "10.78.$2.254"
}

# Each device has a router that lets nothing in that nobody inside has asked for.
new_homes() {
  local case=$1 number=1 part
  new_space "$case" a b router-a router-b net
  net "$case-net" link add internet type bridge
  net "$case-net" link set internet up
  for part in a b; do
    routes "$case-router-$part"
    cable "$case-net" "to-$part" "$case-router-$part" outside
    net "$case-net" link set "to-$part" master internet up
    net "$case-router-$part" addr add "10.79.0.$number/24" dev outside
    net "$case-router-$part" link set outside up
    cable "$case-router-$part" home "$case-$part" eth1
    net "$case-router-$part" addr add "10.80.$number.254/24" dev home
    net "$case-router-$part" link set home up
    net "$case-$part" addr add "10.80.$number.1/24" dev eth1
    net "$case-$part" link set eth1 up
    net "$case-$part" route add default via "10.80.$number.254"
    inside "$case-router-$part" nft -f - <<'RULES' || exit 2
table ip home {
  chain in {
    type filter hook forward priority filter; policy drop;
    iifname "home" accept
    ct state established,related accept
    ct status dnat accept
  }
  chain out {
    type nat hook postrouting priority srcnat;
    oifname "outside" masquerade
  }
}
RULES
    number=$((number + 1))
  done
}

# start <case> <a or b> <arguments of the program>
start() {
  local case=$1 part=$2; shift 2
  ip netns exec "$prefix-$case-$part" \
    setpriv --reuid="${SUDO_UID:-65534}" --regid="${SUDO_GID:-65534}" --clear-groups --no-new-privs \
    "$program" "$@" >"$out/$case-$part" 2>&1 &
}

# They find each other at the switch.
new_case found; plug found 1
# "b" is behind the router. Announcements do not get there, but it knows the address of "a".
new_case routed; plug routed 2
# The same, and nobody knows an address.
new_case unknown; plug unknown 2
# The cable of "b" is out for 30 s, longer than a connection waits.
new_case unplugged; plug unplugged 1
# "b" moves behind the router, and gets a new address there.
new_case moved; plug moved 1
# 100 ms delay and 2% loss, at the switch and behind the router.
new_case slow; plug slow 1
new_case slow-routed; plug slow-routed 2
for part in slow-a slow-b slow-routed-a; do inside "$part" tc qdisc add dev eth1 root netem delay 50ms loss 2%; done
inside slow-routed-b tc qdisc add dev eth2 root netem delay 50ms loss 2%
# Behind different routers. Each knows the address that the other one has at home.
new_homes apart
# The same, and "a" even knows the address of the router of "b".
new_homes outside
# The user has told this router to forward the port. This shows that nothing else is in the way.
new_homes forwarded
inside forwarded-router-b nft 'add chain ip home port { type nat hook prerouting priority dstnat; }'
inside forwarded-router-b nft 'add rule ip home port iifname "outside" udp dport 4002 dnat to 10.80.2.1'

# The kernel first checks for two seconds that nobody else has an IPv6 address.
sleep 2.5
begin=$(date +%s%N)
start found a 1 74 4001 announce 2
start found b 2 74 4002 announce 1
start routed a 1 74 4001 announce 2
start routed b 2 74 4002 announce 1@10.78.1.1:4001
start unknown a 1 74 4001 announce 2
start unknown b 2 74 4002 announce 1
start unplugged a 1 74 4001 announce 2
start unplugged b 2 74 4002 announce 1
start moved a 1 74 4001 announce 2
start moved b 2 74 4002 announce 1@10.78.1.1:4001
start slow a 1 74 4001 announce 2
start slow b 2 74 4002 announce 1
start slow-routed a 1 74 4001 announce 2
start slow-routed b 2 74 4002 announce 1@10.78.1.1:4001
start apart a 1 74 4001 announce 2@10.80.2.1:4002
start apart b 2 74 4002 announce 1@10.80.1.1:4001
start outside a 1 74 4001 announce 2@10.79.0.2:4002
start outside b 2 74 4002 announce 1@10.80.1.1:4001
start forwarded a 1 74 4001 announce 2@10.79.0.2:4002
start forwarded b 2 74 4002 announce 1@10.80.1.1:4001
until_s() { local left=$((begin / 1000000 + $1 * 1000 - $(date +%s%N) / 1000000)); [ "$left" -gt 0 ] && sleep "$(printf '%d.%03d' $((left / 1000)) $((left % 1000)))"; }

until_s 10
net unplugged-net link set b1 down
plug moved 2
until_s 40
net unplugged-net link set b1 up
until_s 76

failed=0
check() { if [ "$1" = 0 ]; then echo "ok      $2"; else echo "FAILED  $2"; failed=1; fi; }
times() { grep "^$3" "$out/$1-$2" | sed -n 's/.* after \([0-9]*\) ms.*/\1/p'; }
# within <case> <part> <event> <from ms> <to ms>: whether it happens for the first time after `from`
within() {
  local time
  time=$(times "$1" "$2" "$3" | awk -v from="$4" '$1 >= from { print; exit }')
  [ -n "$time" ] && [ "$time" -le "$5" ]
  check $? "$1: $2 $3 after ${time:-(never)} ms"
}
both() { within "$1" a "heard 2" "$2" "$3"; within "$1" b "heard 1" "$2" "$3"; }
# never <case> <part> <event>: until the others stop after 74 s
never() {
  local all
  all=$(times "$1" "$2" "$3" | awk '$1 < 73000' | xargs)
  [ -s "$out/$1-$2" ] && [ -z "$all" ]
  check $? "$1: $2 has never $3 before the end${all:+, but after $all ms}"
}
not_reachable() {
  within "$1" a "not reachable 2" 73000 76000
  within "$1" b "not reachable 1" 73000 76000
}

both found 0 2500
never found a lost
both routed 0 2500
never routed a lost
not_reachable unknown
both unplugged 0 2500
within unplugged a "lost 2" 10000 26000
within unplugged b "lost 1" 10000 26000
both unplugged 40000 72000
both moved 0 2500
both moved 10000 30000
within moved b "addresses .*10\.78\.2\.2:4002" 10000 20000
both slow 0 5000
never slow a lost
both slow-routed 0 5000
never slow-routed a lost
not_reachable apart
not_reachable outside
both forwarded 0 5000
# Their way out works, so it is the routers that keep them apart.
inside apart-a ping -c 1 -W 2 -q 10.79.0.2 >/dev/null; check $? "apart: a reaches the router of b"

if [ $failed = 1 ] || [ -n "${SHOW:-}" ]; then for file in "$out"/*-[ab]; do echo "== ${file##*/}"; head -30 "$file"; done; fi
exit $failed
