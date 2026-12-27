# Removes the helper and every unit deckctl generated. Adopted units are not touched.
set -euo pipefail
data=$HOME/.local/share/deckctl
state=$HOME/.local/state/deckctl
export XDG_RUNTIME_DIR=${XDG_RUNTIME_DIR:-/run/user/$(id -u)}
[ -x "$data/current/deckctl" ] && "$data/current/deckctl" internal teardown || true
if [ -e "$state/linger-was-off" ]; then loginctl disable-linger && rm -f "$state/linger-was-off"; fi
[ -L "$HOME/.local/bin/deckctl" ] && rm -f "$HOME/.local/bin/deckctl"
rm -rf "${data:?}/releases" "$data/current" "$data/previous"
if [ "$1" = purge ]; then rm -rf "${data:?}" "${state:?}" "$HOME/.config/deckctl"; echo "removed deckctl, its state and its config"
else echo "removed deckctl, kept state and config"; fi
