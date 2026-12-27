# Swaps the active and the previous release.
set -euo pipefail
data=$HOME/.local/share/deckctl
previous=$(readlink "$data/previous") || { echo "there is no previous release" >&2; exit 1; }
current=$(readlink "$data/current")
"$data/$previous/deckctl" internal selftest >/dev/null
link() { ln -sfn "$1" "$2.new" && mv -fT "$2.new" "$2"; }
link "$previous" "$data/current"
link "$current" "$data/previous"
echo "active: $previous, previous: $current"
