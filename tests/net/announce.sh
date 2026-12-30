#!/bin/bash
# Do two devices in one network find each other? In network namespaces of their own, so nothing
# reaches the real network. All cases run next to each other and take about 70 seconds.
#
#   cargo build --release -p frt-net --example announce
#   sudo tests/net/announce.sh
#
# Each case has a device "a" and a device "b". Both have a cable to switch 1 and one to switch 2.
# The second cable is not plugged in, unless the case says so.
set -u
cd "$(dirname "$0")/../.."
program=$PWD/${CARGO_TARGET_DIR:-target}/release/examples/announce
[ -x "$program" ] || { echo "build it first: cargo build --release -p frt-net --example announce"; exit 2; }
[ "$(id -u)" = 0 ] || { echo "needs root for the network namespaces"; exit 2; }

prefix=frt-announce-$$
out=$(mktemp -d)
cases=()
cleanup() {
  for case in "${cases[@]}"; do for part in a b switch; do
    ip netns pids "$prefix-$case-$part" 2>/dev/null | xargs -r kill 2>/dev/null
    ip netns del "$prefix-$case-$part" 2>/dev/null
  done; done
  rm -rf "$out"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

net() { local part=$1; shift; ip -n "$prefix-$part" "$@"; }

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

# A default route through the shared network.
new_case route
for part in a b; do net "route-$part" route add default via 10.77.1.254; done
# No router, for example two computers with one cable.
new_case no-route
# The default route leads into another network, for example a VPN.
new_case other-route
net other-route-switch link set b2 nomaster
for part in a b; do
  net "other-route-$part" link set eth2 up
  net "other-route-$part" route add default via 10.77.2.254
done
# Only link-local IPv6 addresses.
new_case ipv6
for part in a b; do net "ipv6-$part" addr flush dev eth1 scope global; done
# "b" comes when "a" announces itself only every 30 seconds.
new_case late
# "b" moves to the other network.
new_case moved
net moved-a link set eth2 up
# Three of ten packets get lost.
new_case loss
for part in a b; do ip netns exec "$prefix-loss-$part" tc qdisc add dev eth1 root netem loss 30%; done
# "a" does not know "b".
new_case stranger

ip netns exec "$prefix-route-switch" tcpdump -tt -n -l -i switch1 udp port 47271 >"$out/packets" 2>/dev/null &
# The kernel first checks for two seconds that nobody else has an IPv6 address.
sleep 2.5
begin=$(date +%s)
for case in route no-route other-route ipv6; do start "$case" a 1 66 2; start "$case" b 2 66 1; done
start loss a 1 30 2; start loss b 2 30 1
start stranger a 1 10 3; start stranger b 2 10 1
start late a 1 60 2
start moved a 1 30 2; start moved b 2 30 1
sleep 10
net moved-b link set eth1 down
net moved-b link set eth2 up
sleep 32
start late b 2 15 1
sleep $((begin + 68 - $(date +%s)))

failed=0
check() { if [ "$1" = 0 ]; then echo "ok      $2"; else echo "FAILED  $2"; failed=1; fi; }
# within <case> <part> <event and device> <address> <from ms> <to ms>
within() {
  local time
  time=$(grep -F "$3 at $4" "$out/$1-$2" | head -1 | sed -n 's/.* after \([0-9]*\) ms$/\1/p')
  [ -n "$time" ] && [ "$time" -ge "$5" ] && [ "$time" -le "$6" ]
  check $? "$1: $2 $3 at $4 after ${time:-(never)} ms"
}
both() {
  within "$1" a "found 2" "$2" 0 "$4"; within "$1" a "connected 2" "$2" 0 "$4"
  within "$1" b "found 1" "$3" 0 "$4"; within "$1" b "connected 1" "$3" 0 "$4"
}
both route 10.77.1.2 10.77.1.1 2000
both no-route 10.77.1.2 10.77.1.1 2000
both other-route 10.77.1.2 10.77.1.1 2000
both ipv6 "[fe80::" "[fe80::" 5000
both loss 10.77.1.2 10.77.1.1 10000
# "b" starts after 42 s. The clock of "a" begins a little later than that of this script.
within late a "found 2" 10.77.1.2 41500 44000
within late b "found 1" 10.77.1.1 0 2000
within late b "connected 1" 10.77.1.1 0 2000
within moved a "found 2" 10.77.2.2 10000 13000
within moved b "found 1" 10.77.2.1 10000 13000
within moved b "connected 1" 10.77.2.1 10000 13000
within stranger b "found 1" 10.77.1.1 0 2000
[ "$(cat "$out/stranger-a")" = started ]; check $? "stranger: a reports nothing"

# While asking, each device sends once per second and network. Afterwards, once in 30 seconds.
read -r often rarely < <(awk 'NR == 1 { start = $1 }
  $1 < start + 29.5 { often++ } $1 > start + 32 && $1 < start + 62 { rarely++ }
  END { print often + 0, rarely + 0 }' "$out/packets")
[ "$often" -ge 100 ] && [ "$often" -le 124 ]; check $? "route: $often packets in the first 30 s (2 devices, IPv4 and IPv6)"
[ "$rarely" -ge 1 ] && [ "$rarely" -le 8 ]; check $? "route: $rarely packets in 30 s afterwards"

if [ $failed = 1 ]; then for file in "$out"/*-[ab]; do echo "== ${file##*/}"; cat "$file"; done; fi
exit $failed
