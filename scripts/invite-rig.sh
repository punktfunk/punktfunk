#!/usr/bin/env bash
# A friend's device joins a host through an invite, each behind a simulated home router: the real
# host, the real CLI and the real invite server in one Linux container with no way out.
#
#   scripts/invite-rig.sh [case ...]      # every case, or the numbers named
#
#   host 192.168.1.10 -- router A 31.0.0.2 --+
#                                            +-- internet -- invite server 33.0.0.7
#   friend 192.168.2.10 -- router B 32.0.0.2 +   (router C 34.0.0.2 for case 8)
#
# A router masquerades and drops what nobody inside asked for. An ordinary one keeps one outer
# port for every destination; a strict one picks another port for each. The rig checks both with
# a UDP probe before the first case.
#
# Needs Docker, and in PF_RIG_BIN (default target-linux/debug) Linux builds of `punktfunk-host`,
# `punktfunk` and `punktfunk-invite-server`, the last from its own repository. PF_RIG_IMAGE is an
# image they run in, with curl and python3. It also needs `ip` and `nft`: in the image, or as
# programs in PF_RIG_TOOLS (default target-linux/rig-tools/bin). PF_RIG_NAME names the container.
#
# Case 10 puts a box with a seat behind router A: a door, and its owner's host on a port of its own.
# scripts/invite-rig-seats.py starts that host and stands in for the seat supervisor.
#
# Each case leaves the output of the host and of the CLI in target-linux/rig-logs/case-<n>/. Exits
# 1 when a case ends another way than expected. A privileged container, so never a CI gate.
set -euo pipefail

PORT=9770
API=https://127.0.0.1:47990/api/v1

if [ "${PF_RIG_INSIDE:-}" != 1 ]; then
  REPO=$(cd "$(dirname "$0")/.." && pwd)
  OUT=$REPO/target-linux/rig-logs
  mkdir -p "$OUT"
  exec docker run --rm --name "${PF_RIG_NAME:-pf-invite-rig}" --pull never --privileged --network none \
    -v "$REPO/scripts/invite-rig.sh":/rig.sh:ro -v "$REPO/scripts/invite-rig-seats.py":/seats.py:ro \
    -v "${PF_RIG_BIN:-$REPO/target-linux/debug}":/bins:ro \
    -v "${PF_RIG_TOOLS:-$REPO/target-linux/rig-tools}":/tools:ro \
    -v "$OUT":/out -e PF_RIG_INSIDE=1 \
    "${PF_RIG_IMAGE:-pf-sweep-linux:u2604}" bash /rig.sh "$@"
fi

export PATH=/bins:/tools/bin:$PATH
FAILED=0
CASE=probe
say() { echo "[rig] $*"; }
note() { echo "  $*" | tee -a "/out/$CASE/result.txt"; }
in_ns() { ip netns exec "$@"; }
ok() { note "ok: $1"; }
bad() { note "FAILED: $1"; FAILED=1; }
# check <what> <command...>
check() { local what=$1; shift; if "$@"; then ok "$what"; else bad "$what"; fi; }

# ---- the network ------------------------------------------------------------
# wire <ns> <dev> <addr/len> <ns> <dev> <addr/len>
wire() {
  ip link add "$2" netns "$1" type veth peer name "$5" netns "$4"
  ip -n "$1" addr add "$3" dev "$2"; ip -n "$1" link set "$2" up
  ip -n "$4" addr add "$6" dev "$5"; ip -n "$4" link set "$5" up
}

# router <ns> <number> <wan network>: 192.168.<number>.0/24 inside, <wan network>.2 outside.
router() {
  ip netns add "$1"; ip -n "$1" link set lo up
  wire "$1" wan "$3.2/24" net "$1" "$3.1/24"
  # An address of its own: without one it changes with the devices plugged in, and they lose it.
  ip -n "$1" link add lan address "02:00:00:00:00:0$2" type bridge
  ip -n "$1" addr add "192.168.$2.1/24" dev lan; ip -n "$1" link set lan up
  in_ns "$1" sh -c 'echo 1 > /proc/sys/net/ipv4/ip_forward'
}

# nat <router> <ordinary|strict>. The outer link goes down first: that drops every mapping, or a
# socket that keeps sending would keep the port the last kind gave it.
nat() {
  local how=masquerade via
  via=$(ip -n "$1" -4 -o addr show wan | sed 's/.* \([0-9.]*\)\.2\/24.*/\1.1/')
  ip -n "$1" link set wan down; ip -n "$1" link set wan up
  ip -n "$1" route add default via "$via"
  if [ "$2" = strict ]; then how="masquerade fully-random"; fi
  in_ns "$1" nft -f - <<RULES
flush ruleset
table ip nat {
  chain post { type nat hook postrouting priority 100; oifname "wan" $how; }
}
table ip filter {
  chain input { type filter hook input priority 0; policy accept;
    iifname "wan" ct state new,invalid drop; }
  chain forward { type filter hook forward priority 0; policy accept;
    iifname "wan" ct state new,invalid drop; }
}
RULES
}

# plug <ns> <router> <number> <host part>: the device's one cable, moved to this router.
plug() {
  ip -n "$1" link del eth0 2>/dev/null || true
  ip link add eth0 netns "$1" type veth peer name "$1" netns "$2"
  ip -n "$2" link set "$1" master lan up
  ip -n "$1" addr add "192.168.$3.$4/24" dev eth0; ip -n "$1" link set eth0 up
  ip -n "$1" route add default via "192.168.$3.1"
}

network() {
  for ns in net srv host friend; do ip netns add $ns; ip -n $ns link set lo up; done
  in_ns net sh -c 'echo 1 > /proc/sys/net/ipv4/ip_forward'
  wire srv eth0 33.0.0.7/24 net srv 33.0.0.1/24
  ip -n srv route add default via 33.0.0.1
  router routerA 1 31.0.0; router routerB 2 32.0.0; router routerC 3 34.0.0
  nat routerC ordinary
  plug host routerA 1 10; plug friend routerB 2 10
}

# One socket behind router B sends to two ports of the server's machine and prints the outer
# ports they saw; then a third port there sends to the first of them, which must not get in.
probe() {
  in_ns srv python3 - <<'PY' &
import socket, time
a, b, c = (socket.socket(socket.AF_INET, socket.SOCK_DGRAM) for _ in range(3))
for s, port in ((a, 5000), (b, 5001), (c, 5002)): s.bind(("33.0.0.7", port))
seen = [s.recvfrom(9)[1] for s in (a, b)]
c.sendto(b"stranger", seen[0])
time.sleep(0.2)
for s, to in zip((a, b), seen): s.sendto(str(to[1]).encode(), to)
PY
  sleep 0.5
  in_ns friend python3 - <<'PY'
import socket
s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM); s.settimeout(3)
for port in (5000, 5001): s.sendto(b"x", ("33.0.0.7", port))
print(*(s.recv(20).decode() for _ in range(2)))
PY
  wait $!
}

verify_routers() {
  local first second
  for kind in ordinary strict; do
    nat routerB $kind
    read -r first second < <(probe)
    note "$kind router: outer ports $first and $second toward two destinations"
    if [ "$first" = stranger ]; then bad "a $kind router keeps strangers out"; fi
    if [ $kind = ordinary ]; then check "one port" [ "$first" = "$second" ]
    else check "two ports" [ "$first" != "$second" ]; fi
  done
}

# ---- the programs -----------------------------------------------------------
start_server() {
  ip netns exec srv punktfunk-invite-server --port $PORT --no-ipv6 >> /out/server.log 2>&1 &
  SERVER=$!
}

# A join opens no screen, but the host turns every connect away while it finds no desktop. Pinned
# to gamescope, which it starts itself for a stream, it needs none. start_host [VAR=value ...],
# as a door with DOOR=--door
start_host() {
  mkdir -p /tmp/host
  ip netns exec host env -i PATH="$PATH" HOME=/tmp/host PUNKTFUNK_MGMT_TOKEN=rig NO_COLOR=1 \
    PUNKTFUNK_COMPOSITOR=gamescope RUST_LOG=info,punktfunk_host::invites=debug "$@" \
    punktfunk-host serve --no-mdns ${DOOR:-} >> /out/host.log 2>&1 &
  HOST=$!
  for _ in $(seq 60); do
    if api GET /invites >/dev/null 2>&1; then return; fi
    kill -0 $HOST || break
    sleep 1
  done
  say "the host's management API does not answer"; tail -40 /out/host.log; exit 1
}
stop_host() { kill $HOST; wait $HOST || true; }
use_server() { api PATCH /host/settings "{\"invite_server\":\"33.0.0.7:$PORT\"}" >/dev/null; }

# api <method> <path> [body]
api() {
  in_ns host curl -skf -X "$1" -H "Authorization: Bearer rig" -H "Content-Type: application/json" \
    ${3:+-d "$3"} "$API$2"
}
# pick <python expression over d>, from the JSON on stdin
pick() { python3 -c "import json,sys; d=json.load(sys.stdin); print($1)"; }
# of <expression over i>: the newest invite as the list route shows it
of() { api GET /invites | pick "(lambda i: $1)(next(x for x in d['invites'] if x['id'] == '$INVITE'))"; }
# until_ok <seconds> <what> <command...>
until_ok() {
  local for=$1 what=$2 start=$SECONDS; shift 2
  while ! "$@"; do
    if [ $((SECONDS - start)) -ge "$for" ]; then bad "$what"; return 1; fi
    sleep 0.3
  done
  ok "$what, after $((SECONDS - start)) s"
}

new_invite() {
  local made; made=$(api POST /invites '{}')
  INVITE=$(pick "d['id']" <<< "$made"); LINK=$(pick "d['link']" <<< "$made")
  until_ok 10 "the invite is registered" state_is registered
}
state_is() { [ "$(of "i['state']")" = "$1" ]; }
knocks() { [ "$(of "len(i['knocks'])")" = "$1" ]; }
decide() { api POST "/invites/$INVITE/knocks/$(of "i['knocks'][0]['id']")/$1"; }

# join <name>: the CLI in the friend's namespace, in the background. Output to cli-<name>.out.
join() {
  CLI_OUT=/out/$CASE/cli-$1.out
  mkdir -p "/tmp/friend-$CASE"
  in_ns friend bash -c 'start=$SECONDS
    HOME=$1 NO_COLOR=1 RUST_LOG=info timeout 120 punktfunk join - --json <<< "$2"
    echo "exit $? after $((SECONDS - start)) s"' _ "/tmp/friend-$CASE" "$LINK" > "$CLI_OUT" 2>&1 &
  CLI=$!
}
says() { grep -q -- "$1" "$CLI_OUT"; }
ends() { wait "$CLI" || true; note "$(grep '"ok"' "$CLI_OUT" || echo 'no answer') / $(tail -1 "$CLI_OUT")"; }
# asks: the friend knocks, and the host shows the code the CLI printed.
asks() {
  join "$1"
  until_ok 15 "the knock shows on the host" knocks 1 || return
  until_ok 5 "the CLI prints its code" says '"waiting":true'
  local host; host=$(of "i['knocks'][0]['code']")
  check "both show the code $host" says "$host"
}
gets_in() {
  asks first; decide approve; ends
  check "joined" says '"ok":true'
}
comes_back() {
  join "$1"; ends
  check "joined again" says '"ok":true'
  if says '"waiting"'; then bad "without an approval"; else ok "without an approval"; fi
}
no_path() {
  asks first; decide approve; ends
  check "ends as no direct path" says invite-no-path
}

# ---- the cases --------------------------------------------------------------
case_1() { # both routers ordinary
  new_invite; gets_in
  check "the host has a pairing record" [ "$(of "len(i['devices'])")" = 1 ]
  note "record: $(api GET /native/clients | pick 'd[-1]')"
  comes_back second
}
case_2() { nat routerB strict; new_invite; no_path; } # the friend's router strict
case_3() { nat routerA strict; nat routerB strict; new_invite; no_path; } # both strict
case_4() { # the operator says no
  new_invite; asks first; decide deny; ends
  check "declined" says '"reject":"denied"'
  join second; ends
  check "declined again" says '"reject":"denied"'
  check "no new row on the host" knocks 0
}
case_5() { # the invite is closed
  new_invite; gets_in; api DELETE "/invites/$INVITE"
  join second; ends
  check "ends with the invite" says '"kind":"invite-\(ended\|gone\)"'
}
case_6() { # the invite server is away
  new_invite; gets_in
  kill $SERVER; wait $SERVER || true
  until_ok 60 "the host shows no answer" state_is no_answer
  join away; ends
  check "the CLI says the server is away" says invite-server-unreachable
  start_server
  comes_back back
  until_ok 60 "the host is registered again" state_is registered
}
case_7() { # the friend is in the host's own network
  plug friend routerA 1 20
  new_invite; asks first; decide approve; ends
  if says '"ok":true'; then note "result: joined"; else note "result: not joined"; fi
}
case_8() { # the friend moves to another network
  new_invite; gets_in
  plug friend routerC 3 10
  comes_back moved
}

case_9() { # the host lets the friend in, then refuses the session: it has no desktop
  stop_host
  start_host PUNKTFUNK_COMPOSITOR=
  new_invite; asks first; decide approve; ends
  check "the session is refused" says '"reject":"setup-failed"'
  join second; ends
  check "refused again" says '"reject":"setup-failed"'
  if says '"waiting"'; then bad "without an approval"; else ok "without an approval"; fi
  stop_host
  start_host
}

# drop_at_a <nft match>: router A drops the packets that match. A second call replaces the first.
drop_at_a() {
  in_ns routerA nft -f - <<RULES
add table ip drops
delete table ip drops
table ip drops {
  chain forward { type filter hook forward priority 1; policy accept;
    $1 drop; }
}
RULES
}

case_10() { # a box with a seat: its door lets the friend in, then sends them to the seat's host
  local seat=/out/$CASE/seat.log at
  stop_host
  ip netns exec host python3 /seats.py > "$seat" 2>&1 &
  SEATS=$!
  until_ok 60 "the seat's host is up" [ -S /run/punktfunk/seats.sock ] || return
  DOOR=--door start_host PUNKTFUNK_COMPOSITOR= PUNKTFUNK_CONFIG_DIR=/var/lib/punktfunk \
    PUNKTFUNK_LIBRARY_DIR=/var/lib/punktfunk-seats/library
  use_server

  new_invite; gets_in
  at=$(sed -n 's/.*client connected peer=\(32\.0\.0\.2:[0-9]*\)$/\1/p' /out/host.log | tail -1)
  note "the door saw the friend at $at"
  check "the seat's host opened a path to it" \
    grep -q "path opened for an invited device device=$at addr=31.0.0.2:9779" "$seat"
  check "the friend was sent there" says "redirected to another host.* addr=31.0.0.2 port=9779"
  check "the seat's host saw the friend at the same address" \
    grep -q "client connected peer=$at" "$seat"

  # The seat's host learns its outer port, but router A never sees it send to the friend.
  drop_at_a "udp sport 9779 ip daddr 32.0.0.2 ct state new"
  join unpunched; ends
  check "without its packets the friend times out" says '"kind":"timeout"'
  check "the seat's host never saw it" [ "$(grep -c "client connected" "$seat")" = 1 ]

  # The seat's host can't learn its outer port.
  drop_at_a "udp sport 9779 ip daddr 33.0.0.7"
  join no-path; ends
  check "without a path the seat is unavailable" says '"reject":"seat-unavailable"'

  stop_host; kill $SEATS; wait $SEATS || true
  start_host
}

cleanup() { kill ${HOST:-} ${SERVER:-} ${SEATS:-} 2>/dev/null || true; }
trap cleanup EXIT

ip netns add rig-check && ip netns del rig-check && nft --version >/dev/null
mkdir -p /out/probe; : > /out/probe/result.txt; : > /out/server.log; : > /out/host.log
network
say "routers"; verify_routers
start_server; start_host
use_server

for n in ${*:-1 2 3 4 5 6 7 8 9 10}; do
  CASE=case-$n; mkdir -p "/out/$CASE"; : > "/out/$CASE/result.txt"
  from=$(wc -l < /out/host.log)
  nat routerA ordinary; nat routerB ordinary; plug friend routerB 2 10
  say "case $n"
  case_"$n" || bad "case $n stopped"
  tail -n "+$((from + 1))" /out/host.log > "/out/$CASE/host.log"
done
exit $FAILED
