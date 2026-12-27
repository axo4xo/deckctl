# Verifies an uploaded release, self-tests it, then switches the links atomically.
# Arguments: release id, sha256.
set -euo pipefail
release=$1 digest=$2
data=$HOME/.local/share/deckctl
dir=$data/releases/$release
if [ -f "$dir/deckctl.partial" ]; then
  echo "$digest  $dir/deckctl.partial" | sha256sum --check --status || { rm -f "$dir/deckctl.partial"; echo "digest mismatch, upload discarded" >&2; exit 1; }
  chmod 755 "$dir/deckctl.partial"
  "$dir/deckctl.partial" internal selftest >/dev/null
  mv -f "$dir/deckctl.partial" "$dir/deckctl"
fi
echo "$digest  $dir/deckctl" | sha256sum --check --status || { echo "installed binary does not match" >&2; exit 1; }
link() { ln -sfn "$1" "$2.new" && mv -fT "$2.new" "$2"; }
current=$(readlink "$data/current" 2>/dev/null || true)
if [ "$current" != "releases/$release" ]; then
  [ -n "$current" ] && link "$current" "$data/previous"
  link "releases/$release" "$data/current"
fi
mkdir -p "$HOME/.local/bin"
if [ -e "$HOME/.local/bin/deckctl" ] && [ ! -L "$HOME/.local/bin/deckctl" ]; then
  echo "~/.local/bin/deckctl exists and is not managed by deckctl" >&2; exit 1
fi
link "$data/current/deckctl" "$HOME/.local/bin/deckctl"
# Keep the active and the previous release, plus the newest other one.
keep=$(printf '%s\n%s\n' "$(readlink "$data/current")" "$(readlink "$data/previous" 2>/dev/null || true)")
ls -1t "$data/releases" | while read -r old; do
  grep -qx "releases/$old" <<<"$keep" && continue
  extra=$((${extra:-0} + 1))
  [ "$extra" -gt 1 ] && rm -rf "${data:?}/releases/$old"
  true
done
printf 'previous=%s\nbinary=%s\n' "$(readlink "$data/previous" 2>/dev/null || true)" "$HOME/.local/bin/deckctl"
