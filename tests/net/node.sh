#!/bin/bash
# Do two devices stay connected if their network changes? In network namespaces of their own, so
# nothing reaches the real network. All cases run next to each other and take about 50 seconds.
#
#   cargo build --release -p frt-net --example node
#   sudo tests/net/node.sh
#
# Each case has a device "a" and a device "b" with a cable to one switch, unless it says otherwise.
set -u
cd "$(dirname "$0")/../.."
program=$PWD/${CARGO_TARGET_DIR:-target}/release/examples/node
[ -x "$program" ] || { echo "build it first: cargo build --release -p frt-net --example node"; exit 2; }
[ "$(id -u)" = 0 ] || { echo "needs root for the network namespaces"; exit 2; }

prefix=frt-node-$$
out=$(mktemp -d)
cases=()
cleanup() {
  for case in "${cases[@]}"; do for part in a b switch; do
    ip netns pids "$prefix-$case-$part" 2>/dev/null | xargs -r kill -9 2>/dev/null
    ip netns del "$prefix-$case-$part" 2>/dev/null
  done; done
  rm -rf "$out"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

net() { local part=$1; shift; ip -n "$prefix-$part" "$@"; }

# "a" is 10.77.1.1 and "b" is 10.77.1.2, both with a second cable that is not plugged in.
new_case() {
  local case=$1 part cable number=1
  cases+=("$case")
  for part in a b switch; do ip netns add "$prefix-$case-$part"; net "$case-$part" link set lo up; done
  for cable in 1 2; do
    net "$case-switch" link add "switch$cable" type bridge
    net "$case-switch" link set "switch$cable" up
  done
  for part in a b; do
    for cable in 1 2; do
      net "$case-switch" link add "$part$cable" type veth peer name "eth$cable" netns "$prefix-$case-$part"
      net "$case-switch" link set "$part$cable" master "switch$cable" up
      net "$case-$part" addr add "10.77.$cable.$number/24" dev "eth$cable"
    done
    net "$case-$part" link set eth1 up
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

# wait_open <case> <a or b> <port>: until the program has it. Before that, the kernel answers a call with
# an error, and the other side waits a second before it calls again.
wait_open() {
  local _
  for _ in $(seq 250); do
    [ -n "$(ip netns exec "$prefix-$1-$2" ss -Hlun "sport = :$3")" ] && return
    sleep 0.02
  done
  echo "$1: $2 does not open its port"
}

# listen <case>: every packet of the network, except those that the kernel sends to find neighbours
# and routers, and to join a group.
listen() {
  ip netns exec "$prefix-$1-switch" tcpdump -tt -n -l -i switch1 udp or tcp or icmp >"$out/$1-packets" 2>/dev/null &
}

# They find each other. There is a router and a server for names, and nobody may ask them.
new_case found
for part in a b; do net "found-$part" route add default via 10.77.1.254; done
listen found
# No announcements. Only "b" knows an address.
new_case address
listen address
# Only link-local IPv6 addresses. "a" has two cables, and "b" is not at the first one. Only "b" can
# begin the connection then.
new_case ipv6
for part in a b; do
  net "ipv6-$part" addr flush dev eth1 scope global
  net "ipv6-$part" addr flush dev eth2 scope global
  net "ipv6-$part" link set eth2 up
done
net ipv6-b link set eth1 down
# The only cable gets plugged in after the start. Only link-local again, so it needs a new socket.
new_case plugged
for part in a b; do net "plugged-$part" addr flush dev eth1 scope global; done
net plugged-b link set eth1 down
# "b" moves to the other network. "a" is in both.
new_case moved
net moved-a link set eth2 up
# Both get another address, one shortly after the other. The cables stay where they are, and there is
# always something to say, so the connection can notice by itself where the other one is now. If not, a
# new one begins at once.
new_case renumbered
# The cable is unplugged at the switch for a few seconds. The devices do not see that.
new_case unplugged
# "b" is killed.
new_case killed
# 100 ms delay and 2% loss.
new_case slow
for part in a b; do ip netns exec "$prefix-slow-$part" tc qdisc add dev eth1 root netem delay 50ms loss 2%; done
# Nobody knows the other one.
new_case strangers

# The kernel first checks for two seconds that nobody else has an IPv6 address.
sleep 2.5
begin=$(date +%s%N)
for case in found ipv6 plugged moved renumbered unplugged killed slow; do
  start "$case" a 1 44 4001 announce 2
  start "$case" b 2 44 4002 announce 1
done
start strangers a 1 20 4001 announce 3
start address a 1 20 4001 quiet 2
wait_open strangers a 4001
start strangers b 2 20 4002 quiet 1@10.77.1.1:4001
wait_open address a 4001
start address b 2 20 4002 quiet 1@10.77.1.1:4001
until_s() { local left=$((begin / 1000000 + $1 * 1000 - $(date +%s%N) / 1000000)); [ "$left" -gt 0 ] && sleep "$(printf '%d.%03d' $((left / 1000)) $((left % 1000)))"; }

until_s 10
net plugged-b link set eth1 up
net moved-b link set eth1 down
net moved-b link set eth2 up
net renumbered-b addr flush dev eth1 scope global
net renumbered-b addr add 10.77.1.12/24 dev eth1
net unplugged-switch link set b1 down
ip netns pids "$prefix-killed-b" | xargs -r kill -9
until_s 15
net unplugged-switch link set b1 up
until_s 18
net renumbered-a addr flush dev eth1 scope global
net renumbered-a addr add 10.77.1.11/24 dev eth1
until_s 46

failed=0
check() { if [ "$1" = 0 ]; then echo "ok      $2"; else echo "FAILED  $2"; failed=1; fi; }
# within <case> <part> <event> <from ms> <to ms>: whether it happens for the first time after `from`
within() {
  local time
  time=$(grep -F "$3" "$out/$1-$2" | sed -n 's/.* after \([0-9]*\) ms.*/\1/p' | awk -v from="$4" '$1 >= from { print; exit }')
  [ -n "$time" ] && [ "$time" -le "$5" ]
  check $? "$1: $2 $3 after ${time:-(never)} ms"
}
both() { within "$1" a "heard 2" "$2" "$3"; within "$1" b "heard 1" "$2" "$3"; }
# never <case> <part> <event> [<from ms>]: until the others stop after 44 s
never() {
  local times from=${4:-0}
  times=$(grep -F "$3" "$out/$1-$2" | sed -n 's/.* after \([0-9]*\) ms.*/\1/p' | awk -v from="$from" '$1 >= from && $1 < 43000' | xargs)
  [ -z "$times" ]
  check $? "$1: $2 has never $3 before the end${4:+ from $4 ms on}${times:+, but after $times ms}"
}
# If both call at the same moment, one of the two connections replaces the other, and that can look like
# a loss. It is over by the time at which they must have heard each other.
stays() { never "$1" "$2" lost "$3"; }

# goes_on <case> <part> <from ms>: whether it always hears the other one again within 2.5 s, no matter
# whether a connection has ended or only says nothing
goes_on() {
  local gaps
  gaps=$(awk -v from="$3" '
    { time = 0; for (i = 1; i < NF; i++) if ($i == "after") time = $(i + 1) }
    time < from || time >= 43000 { next }
    /^silent/ && $4 > 2500 { print $4 }
    /^lost/ { lost = 1 }
    /^heard/ { lost = 0 }
    END { if (lost) print "never again" }' "$out/$1-$2" | xargs)
  [ -z "$gaps" ]
  check $? "$1: $2 goes on from $3 ms on${gaps:+, but was silent for $gaps ms}"
}

both found 0 2500
within found a "addresses 10.77.1.1:4001" 1000 2500
stays found a 2500
both address 0 2500
both ipv6 0 10000
both plugged 10000 16000
both moved 0 2500
both moved 10000 16000
within moved b "addresses 10.77.2.2:4002" 15000 20000
both renumbered 0 2500
goes_on renumbered a 2500
goes_on renumbered b 2500
within renumbered b "addresses 10.77.1.12:4002" 15000 20000
within renumbered a "addresses 10.77.1.11:4001" 23000 28000
both unplugged 0 2500
# Shorter than the connection waits, so the messages just go on.
stays unplugged a 2500
within killed a "lost 2" 10000 25500
both slow 0 5000
stays slow a 5000
never strangers a reached
never strangers b heard

# Who sent something to whom, and not only between these two.
only() {
  local others
  others=$(grep -vE ' (IP|IP6) (10\.77\.1\.[12]|fe80::[0-9a-f:]+)\.[0-9]+ > (10\.77\.1\.[12]\.[0-9]+|224\.0\.0\.251\.47271|fe80::[0-9a-f:]+\.[0-9]+|ff02::fb\.47271): UDP' "$out/$1-packets" | head -5)
  [ -s "$out/$1-packets" ] && [ -z "$others" ]
  check $? "$1: nobody else is asked for anything ($(wc -l <"$out/$1-packets") packets)${others:+: $others}"
}
only found
only address
# Only the port. The same digits can also be part of a time.
announced=$(grep -E '\.47271(:| >)' "$out/address-packets" | head -3)
[ -z "$announced" ]; check $? "address: nothing is announced${announced:+: $announced}"

if [ $failed = 1 ] || [ -n "${SHOW:-}" ]; then for file in "$out"/*-[ab]; do echo "== ${file##*/}"; head -30 "$file"; done; fi
exit $failed
