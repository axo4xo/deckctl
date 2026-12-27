# Read-only facts about a host that has no deckctl yet. Prints key=value lines.
say() { printf '%s=%s\n' "$1" "$2"; }
have() { command -v "$1" >/dev/null 2>&1 && echo yes || echo no; }
. /etc/os-release
say os "$ID"
say os_version "${VERSION_ID:-rolling}"
say arch "$(uname -m)"
say kernel "$(uname -r)"
say glibc "$(ldd --version 2>&1 | head -n1 | grep -oE '[0-9]+\.[0-9]+$')"
say hostname "$(cat /proc/sys/kernel/hostname)"
say product "$(cat /sys/class/dmi/id/product_name 2>/dev/null)"
say machine "$(printf 'deckctl:%s' "$(cat /etc/machine-id)" | sha256sum | cut -c1-16)"
say user "$(id -un)"
say home "$HOME"
say home_free_gib "$(df --output=avail -BG "$HOME" | tail -n1 | tr -dc 0-9)"
say memory_mib "$(awk '/MemTotal/ {print int($2/1024)}' /proc/meminfo)"
say ac "$(cat /sys/class/power_supply/AC*/online 2>/dev/null | head -n1)"
say session "$(ps -eo comm= | grep -oE '^(gamescope-wl|plasmashell)' | sort -u | paste -sd, -)"
say games "$(pgrep -c -f 'reaper SteamLaunch AppId=' || true)"
say other_ssh_sessions "$(( $(ps -eo comm= | grep -c '^sshd-session' ) / 2 - 1 ))"
for tool in rsync systemd-run busctl gamescopectl kscreen-doctor t3 tailscale; do say "tool_$tool" "$(have $tool)"; done
say deckctl "$(readlink "$HOME/.local/bin/deckctl" 2>/dev/null)"
say nics "$(for n in /sys/class/net/*; do [ -e "$n/device" ] && basename "$n"; done | paste -sd, -)"
