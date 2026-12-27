#!/bin/bash
# Captures the readable hardware state of a Deck as a test fixture, without serials, MACs or IDs.
# Usage: scripts/capture-fixture.sh <ssh target> testdata/<name>
set -euo pipefail
target=$1 out=$2
mkdir -p "$out"
ssh -o BatchMode=yes -o StrictHostKeyChecking=yes "$target" bash -s <<'REMOTE' | tar -xf - -C "$out"
set -euo pipefail
shopt -s nullglob
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
keep() { # Copies by content, because sysfs reports wrong sizes.
  for file in "$@"; do
    [ -f "$file" ] || continue
    mkdir -p "$tmp$(dirname "$file")"
    timeout 2 cat "$file" > "$tmp$file" 2>/dev/null || rm -f "$tmp$file"
  done
}
keep /etc/os-release /proc/sys/kernel/{hostname,osrelease} /proc/{uptime,loadavg,meminfo,stat} /proc/pressure/memory
keep /sys/class/dmi/id/product_name /sys/power/suspend_stats/success
keep /sys/class/drm/card*-*/{status,enabled,dpms} /sys/class/drm/card*/device/gpu_busy_percent
keep /sys/class/power_supply/*/{type,online,capacity,status,current_now,voltage_now,power_now,charge_full,charge_full_design}
keep /sys/class/hwmon/*/{name,*_input,*_average,*_label} /sys/class/backlight/*/{brightness,max_brightness}
for net in /sys/class/net/*; do
  name=${net##*/}
  [ "$name" = lo ] && continue
  keep "$net/operstate"
  echo 02:00:00:00:00:01 > "$tmp$net/address"
  [ -e "$net/phy80211" ] && mkdir -p "$tmp$net/wireless" && touch "$tmp$net/wireless/keep"
  driver=$(readlink "$net/device/driver" || true)
  [ -n "$driver" ] && mkdir -p "$tmp$net/device" && ln -s "/sys/bus/drivers/${driver##*/}" "$tmp$net/device/driver"
done
echo 0123456789abcdef0123456789abcdef > "$tmp/etc/machine-id"
echo steamdeck > "$tmp/proc/sys/kernel/hostname"
for comm in /proc/[0-9]*/comm; do
  case $(cat "$comm" 2>/dev/null) in gamescope-wl | plasmashell | kwin_wayland) keep "$comm" ;; esac
done
chmod -R u+w "$tmp"
tar -C "$tmp" -cf - .
REMOTE
