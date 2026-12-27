#!/bin/bash
# Prepares a public gateway for deckctl. An administrator runs it as root on the gateway itself:
#   setup.sh install "<public key of the Deck>"      restricted login and the lease timer
#   setup.sh route <name> <port> <deck address:port> one TCP route, closed until the Deck asks
#   setup.sh remove-route <name>
#   setup.sh uninstall
# It never touches sshd_config, the firewall or any other service.
set -euo pipefail

user=deckctl-gw
home=/var/lib/deckctl-gw
bin=/usr/local/bin/deckctl
policy=/etc/deckctl/gateway.toml
units=/etc/systemd/system
proxy=/usr/lib/systemd/systemd-socket-proxyd
[ -x "$proxy" ] || proxy=/lib/systemd/systemd-socket-proxyd

die() { echo "error: $*" >&2; exit 1; }
[ "$(id -u)" = 0 ] || die "run this as root on the gateway"
check_name() { [[ $1 =~ ^[a-z0-9][a-z0-9-]{0,31}$ ]] || die "\"$1\" is not a route name"; }
check_port() { [[ $1 =~ ^[1-9][0-9]{0,4}$ ]] && [ "$1" -le 65535 ] || die "\"$1\" is not a port"; }

install_gateway() {
  local key=${1:-}
  [[ $key =~ ^ssh-ed25519\ [A-Za-z0-9+/=]+(\ [A-Za-z0-9@._-]+)?$ ]] || die "pass the Deck's ssh-ed25519 public key in quotes"
  command -v visudo >/dev/null || die "sudo is needed for the restricted login"
  [ -x "$proxy" ] || die "systemd-socket-proxyd is missing"
  local new; new=$(dirname "$0")/deckctl
  [ -f "$new" ] || die "put the Linux build of deckctl next to this script"
  install -m 755 "$new" "$bin.new" && mv -f "$bin.new" "$bin"

  id "$user" >/dev/null 2>&1 || useradd --system --create-home --home-dir "$home" --shell /bin/sh "$user"
  # No password login. "!" would lock the account for keys too when sshd runs without PAM.
  usermod -p '*' "$user"
  install -d -m 755 "$home/.ssh"
  printf 'restrict,command="sudo -n %s internal route" %s\n' "$bin" "$key" >"$home/.ssh/authorized_keys"
  chmod 644 "$home/.ssh/authorized_keys"

  local rule; rule=$(mktemp)
  echo "$user ALL=(root) NOPASSWD: $bin internal route" >"$rule"
  visudo -cqf "$rule" || die "sudo rejected the rule"
  install -m 440 "$rule" /etc/sudoers.d/deckctl-gw && rm -f "$rule"

  install -d -m 755 /etc/deckctl
  install -d -m 700 /var/lib/deckctl
  [ -e "$policy" ] || printf '# Routes the Deck may open. Written by setup.sh.\n[route]\n' >"$policy"

  cat >"$units/deckctl-lease.service" <<EOF
[Unit]
Description=Close deckctl routes whose lease ended

[Service]
Type=oneshot
Environment=HOME=/root
ExecStart=$bin internal route
StandardInput=data
StandardInputText={"op":"status"}
StandardOutput=null
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
ReadWritePaths=/var/lib/deckctl
EOF
  cat >"$units/deckctl-lease.timer" <<EOF
[Unit]
Description=Close deckctl routes whose lease ended

[Timer]
OnActiveSec=5
OnUnitActiveSec=30
AccuracySec=5

[Install]
WantedBy=timers.target
EOF
  systemctl daemon-reload
  systemctl enable --quiet --now deckctl-lease.timer
  echo "installed, $user can only open routes listed in $policy"
}

add_route() {
  local name=${1:-} port=${2:-} deck=${3:-}
  check_name "$name"; check_port "$port"
  [[ $deck =~ ^([0-9.]+|\[[0-9a-f:]+\]):([0-9]+)$ ]] || die "the Deck's address must look like 100.64.0.1:25565"
  check_port "${BASH_REMATCH[2]}"
  [ -e "$policy" ] || die "run install first"
  local unit=deckctl-route-$name
  if ! systemctl is-active --quiet "$unit.socket" && ss -Hltn "sport = :$port" | grep -q .; then
    die "port $port is already in use here, nothing was changed"
  fi
  cat >"$units/$unit.socket" <<EOF
[Unit]
Description=deckctl public route $name
PartOf=$unit.service

[Socket]
# IPv4 only, so no second path opens unnoticed.
ListenStream=0.0.0.0:$port
NoDelay=yes
EOF
  cat >"$units/$unit.service" <<EOF
[Unit]
Description=deckctl public route $name
Requires=$unit.socket
After=$unit.socket

[Service]
# "exec" makes a route that cannot start fail at the Deck instead of looking open.
Type=exec
ExecStart=$proxy $deck
DynamicUser=yes
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
PrivateDevices=yes
CapabilityBoundingSet=
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX
EOF
  drop_policy "$name"
  printf '\n[route.%s]\nunit = "%s.service"\nttl_seconds = 120\n' "$name" "$unit" >>"$policy"
  systemctl daemon-reload
  echo "route $name: public tcp $port to $deck, closed until the Deck opens it"
  echo "your firewall must allow tcp $port, this script does not change it"
}

drop_policy() {
  local new kept; new=$(mktemp)
  kept=$(awk -v section="[route.$1]" '/^\[/ { skip = ($0 == section) } !skip' "$policy" | cat -s)
  printf '%s\n' "$kept" >"$new" # $() dropped trailing blank lines, so repeated runs do not add any
  install -m 644 "$new" "$policy" && rm -f "$new"
}

remove_route() {
  check_name "${1:-}"
  systemctl stop "deckctl-route-$1.service" "deckctl-route-$1.socket" 2>/dev/null || true
  rm -f "$units/deckctl-route-$1.service" "$units/deckctl-route-$1.socket"
  [ -e "$policy" ] && drop_policy "$1"
  systemctl daemon-reload
  echo "removed route $1"
}

uninstall_gateway() {
  systemctl disable --quiet --now deckctl-lease.timer 2>/dev/null || true
  for unit in "$units"/deckctl-route-*.socket; do
    [ -e "$unit" ] || continue
    unit=${unit##*/deckctl-route-}
    remove_route "${unit%.socket}"
  done
  rm -f "$units"/deckctl-lease.{service,timer} /etc/sudoers.d/deckctl-gw "$bin"
  rm -rf /etc/deckctl /var/lib/deckctl
  if id "$user" >/dev/null 2>&1; then userdel --remove "$user" 2>/dev/null; fi
  systemctl daemon-reload
  echo "removed the deckctl gateway"
}

case ${1:-} in
  install) install_gateway "${2:-}" ;;
  route) add_route "${2:-}" "${3:-}" "${4:-}" ;;
  remove-route) remove_route "${2:-}" ;;
  uninstall) uninstall_gateway ;;
  *) sed -n '2,8s/^# \{0,1\}//p' "$0"; exit 2 ;;
esac
