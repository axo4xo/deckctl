#!/bin/bash
# End-to-end test of deploy/gateway/setup.sh in a throwaway Debian container with a real systemd,
# sshd and sudo. Needs rootless podman on Linux x86-64. Everything stays on 127.0.0.1.
# Usage: test-gateway.sh <deckctl Linux build> <setup.sh>
set -euo pipefail
binary=$(realpath "$1") setup=$(realpath "$2")
name=deckctl-gateway-test
work=$(mktemp -d)
cleanup() { podman rm -f "$name" >/dev/null 2>&1 || true; rm -rf "$work"; }
trap cleanup EXIT

passed=0
ok() { passed=$((passed + 1)); echo "ok    $*"; }
fail() { echo "FAIL  $*" >&2; podman exec "$name" journalctl --no-pager -n 30 >&2 || true; exit 1; }
inside() { podman exec "$name" "$@"; }
route() { ssh "${ssh_options[@]}" deckctl-gw@127.0.0.1 "${2:-route}" <<<"$1"; }
reachable() { curl -fsS --max-time 3 http://127.0.0.1:28080/ >/dev/null 2>&1; }

podman build -q -t "$name" - >/dev/null <<'EOF'
FROM docker.io/library/debian:12-slim
RUN apt-get update -qq && apt-get install -qqy --no-install-recommends \
    systemd systemd-sysv openssh-server sudo iproute2 python3-minimal libpython3-stdlib >/dev/null
CMD ["/sbin/init"]
EOF
# The units use mount namespaces, which a default rootless container forbids.
podman run -d --name "$name" --systemd=always --cap-add SYS_ADMIN --security-opt unmask=ALL -p 127.0.0.1:2222:22 -p 127.0.0.1:28080:28080 "$name" >/dev/null
for _ in $(seq 60); do inside systemctl is-active --quiet ssh 2>/dev/null && break; sleep 0.5; done
inside systemctl is-active --quiet ssh || fail "sshd did not start"
backend() { inside systemd-run --quiet --unit=backend python3 -m http.server --bind 127.0.0.1 18080; sleep 1; }
backend

ssh-keygen -q -t ed25519 -N "" -C deckctl-gateway -f "$work/key"
printf '[127.0.0.1]:2222 %s\n' "$(inside cat /etc/ssh/ssh_host_ed25519_key.pub)" >"$work/known_hosts"
ssh_options=(-F none -p 2222 -i "$work/key" -T -o IdentitiesOnly=yes -o BatchMode=yes
  -o StrictHostKeyChecking=yes -o "UserKnownHostsFile=$work/known_hosts")
inside mkdir -p /root/setup
podman cp "$binary" "$name:/root/setup/deckctl"
podman cp "$setup" "$name:/root/setup/setup.sh"
key=$(cat "$work/key.pub")

inside bash /root/setup/setup.sh install "not a key" 2>/dev/null && fail "accepted a broken key"
inside bash /root/setup/setup.sh install "$key" >/dev/null
inside bash /root/setup/setup.sh route web 28080 127.0.0.1:18080 >/dev/null
before=$(inside sh -c 'cat /var/lib/deckctl-gw/.ssh/authorized_keys /etc/deckctl/gateway.toml | sha256sum')
inside bash /root/setup/setup.sh install "$key" >/dev/null
inside bash /root/setup/setup.sh route web 28080 127.0.0.1:18080 >/dev/null
[ "$before" = "$(inside sh -c 'cat /var/lib/deckctl-gw/.ssh/authorized_keys /etc/deckctl/gateway.toml | sha256sum')" ] || fail "a second install changed something"
ok "installing twice changes nothing"
inside bash /root/setup/setup.sh route ssh 22 127.0.0.1:22 2>/dev/null && fail "took a port that is in use"
ok "a port in use is refused"

reachable && fail "open before anyone asked"
[ "$(route '{"op":"status"}')" = '{"leases":{}}' ] || fail "status"
ok "closed by default"
route '{"op":"renew","route":"web"}' | grep -q '"web"' || fail "renew"
reachable || fail "not reachable after renew"
ok "open after the Deck asked"
route '{"op":"renew","route":"ssh"}' >/dev/null 2>&1 && fail "opened an unlisted route"
route '{"op":"renew","route":"web;id"}' >/dev/null 2>&1 && fail "accepted a strange name"
ok "only listed routes open"
inside bash /root/setup/setup.sh route broken 28082 127.0.0.1:18082 >/dev/null
inside sed -i 's|^ExecStart=.*|ExecStart=/nonexistent|' /etc/systemd/system/deckctl-route-broken.service
inside systemctl daemon-reload
route '{"op":"renew","route":"broken"}' >/dev/null 2>&1 && fail "called a route open that never started"
inside bash /root/setup/setup.sh remove-route broken >/dev/null
inside grep -q broken /etc/deckctl/gateway.toml && fail "remove-route left the route in the policy"
ok "a route that cannot start is reported"
route '' 'cat /etc/shadow' 2>/dev/null | grep -q root && fail "ran a foreign command"
ssh "${ssh_options[@]}" -o ExitOnForwardFailure=yes -N -R 0.0.0.0:28081:127.0.0.1:22 deckctl-gw@127.0.0.1 2>/dev/null && fail "forwarded a port"
inside su -s /bin/sh deckctl-gw -c 'sudo -n id' >/dev/null 2>&1 && fail "sudo allows more than one command"
ok "the key can do nothing else"
route '{"op":"release","route":"web"}' >/dev/null
reachable && fail "open after release"
sleep 1; reachable && fail "the socket started the route again"
ok "closed after release, connections cannot reopen it"

inside sed -i 's/^ttl_seconds = .*/ttl_seconds = 30/' /etc/deckctl/gateway.toml
route '{"op":"renew","route":"web"}' >/dev/null
reachable || fail "not reachable before the lease ends"
started=$SECONDS
while reachable; do [ $((SECONDS - started)) -lt 90 ] || fail "the lease never ended"; sleep 2; done
ok "closed by itself $((SECONDS - started)) s after the last renewal"

route '{"op":"renew","route":"web"}' >/dev/null
podman stop -t 5 "$name" >/dev/null
# podman needs a moment to give the ports back.
for _ in $(seq 10); do podman start "$name" >/dev/null 2>&1 && break; sleep 1; done
for _ in $(seq 60); do inside systemctl is-active --quiet ssh 2>/dev/null && break; sleep 0.5; done
backend
inside ss -Hltn 'sport = :28080' | grep -q . && fail "listening after a reboot"
reachable && fail "open after a reboot"
route '{"op":"renew","route":"web"}' >/dev/null
reachable || fail "cannot be opened again after a reboot"
ok "closed after a reboot until the Deck asks again"

inside bash /root/setup/setup.sh uninstall >/dev/null
left=$(inside sh -c 'ls -d /etc/deckctl /var/lib/deckctl* /usr/local/bin/deckctl /etc/sudoers.d/deckctl-gw /etc/systemd/system/deckctl-* 2>/dev/null; getent passwd deckctl-gw' || true)
[ -z "$left" ] || fail "uninstall left: $left"
route '{"op":"status"}' >/dev/null 2>&1 && fail "the key still works"
ok "uninstall removes everything"
echo "$passed checks passed"
